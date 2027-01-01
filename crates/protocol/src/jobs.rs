//! Jobs: plans of file operations the server makes and an Agent carries out
//! (ADR 0006).
//!
//! A [`Job`] is an ordered list of [`Operation`]s in one Media library. The
//! server plans every one of them, down to the absolute paths and the tag
//! values; the Agent decides nothing, except to refuse. Each operation says
//! what it expects to find ([`Expect`]: the file it reads has this content,
//! the path it creates has nothing there), and the Agent checks that before
//! touching anything, so a plan made against a tree that has changed since
//! is refused instead of carried out on the wrong files.
//!
//! # The conversation
//!
//! 1. The server sends [`Command::JobAvailable`](crate::Command::JobAvailable)
//!    when a job is queued for the Agent. Whenever the Agent is idle (after
//!    the welcome, after each job, and on that command) it asks with
//!    [`AgentMessage::TakeJob`](crate::AgentMessage::TakeJob).
//! 2. The server answers [`ServerMessage::Job`](crate::ServerMessage::Job)
//!    with the next queued job, or
//!    [`ServerMessage::NoJob`](crate::ServerMessage::NoJob).
//! 3. The Agent carries out the operations in order, sending a
//!    [`JobProgress`] after each, and a [`JobFinished`] at the end. It stops
//!    at the first operation that doesn't end [`OperationOutcome::Done`],
//!    unless the job only hashes files ([`goes_on`]): then it carries out
//!    the rest, and the job fails at its end. An Agent before 1.10 stops
//!    there in any job.
//! 4. [`Command::CancelJob`](crate::Command::CancelJob) stops it between
//!    operations, never inside one, nor before an `rmdir` that follows one
//!    it has carried out.
//!
//! An Agent runs one job at a time. When its connection ends it stops the
//! job after the operation it is in: it can't report the rest. The server
//! fails a job whose connection ended (it doesn't resume it, because the
//! operation in flight may or may not have happened); planning it again is
//! safe, since every operation checks what it expects first.
//!
//! What the Agent did may not have reached the server by then. So it keeps
//! every [`JobProgress`] the server hasn't confirmed hearing, and sends
//! them again after the next welcome, before its `take_job`; the server's
//! answer to a `take_job` confirms everything sent before it on that
//! connection. A server ignores progress it has heard already, or for a job
//! that isn't running, so this needs nothing new from either side: one that
//! records it late does so for a job its connection's end cut off, for the
//! next operation it has no outcome for.

use serde::{Deserialize, Serialize};

/// The most a job's operations may come to, serialised as JSON, in bytes:
/// every path, tag value and base64-encoded cover or sidecar counts. The
/// server refuses a bigger plan, however it is made, because the Agent gets
/// it in one [`ServerMessage::Job`](crate::ServerMessage::Job), which with
/// [`JOB_MESSAGE_OVERHEAD`] must fit in
/// [`MAX_MESSAGE_BYTES`](crate::MAX_MESSAGE_BYTES).
pub const PLAN_MAX_BYTES: usize = 12 << 20;

/// How much bigger a `job` message is than its operations, at most: the
/// `type` and the `job_id`.
pub const JOB_MESSAGE_OVERHEAD: usize = 64;

const _: () = assert!(PLAN_MAX_BYTES + JOB_MESSAGE_OVERHEAD <= crate::MAX_MESSAGE_BYTES);

/// A Media library's trash, a hidden folder in its root: [`Operation::Trash`]
/// moves files there, under a folder per plan named by when it was made
/// (`.discurator-trash/2026-11-11T10-20-30Z/<path>`), and
/// [`Operation::Remove`] is the one operation that deletes, and only inside
/// it. Rendered paths can't reach it, since sanitising removes leading dots.
pub const TRASH_FOLDER: &str = ".discurator-trash";

/// A job's id in the server's database.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(transparent)]
pub struct JobId(pub i64);

impl std::fmt::Display for JobId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// A job for an Agent to carry out: the answer to a `take_job`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Job {
    pub job_id: JobId,
    /// In the order they are carried out. An operation refers to an earlier
    /// one by its index in this list ([`Expect::WrittenBy`]).
    pub operations: Vec<Operation>,
}

/// One file operation. Every path is absolute: a Media library's root and
/// a path relative to it, joined with `/`. The Agent checks each against
/// its allowed library roots, with symlinks resolved, when it carries the
/// operation out, and refuses one outside them.
///
/// No operation replaces a file by writing over it. A file is written to a
/// temporary file beside it under a short random name (`.dsc-<random>.tmp`;
/// the real name may already be 255 bytes long) and renamed into place, so
/// it is never left half written.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "openapi", schema(as = FileOperation))]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Operation {
    /// Make a directory, and any missing above it. One that is already
    /// there is fine; a file there is a refusal.
    Mkdir {
        #[cfg_attr(
            feature = "openapi",
            schema(example = "/srv/music/Utada Hikaru/1999 - First Love")
        )]
        path: String,
    },
    /// Move a file to where nothing is. Its folder must exist.
    Move {
        from: String,
        to: String,
        /// What `from` must be.
        expect: Expect,
    },
    /// Rewrite a FLAC file's Vorbis comments. Every comment whose name
    /// (ignoring case) is in `set` or `remove` goes; the others stay. Its
    /// audio must come out unchanged, or the new file is discarded as
    /// corrupt.
    WriteTags {
        path: String,
        expect: Expect,
        /// The comments to write, in this order.
        set: Vec<VorbisComment>,
        /// Names whose comments are removed, without new ones.
        remove: Vec<String>,
    },
    /// Embed a front cover in a FLAC file, replacing any front cover it has.
    /// Its audio must come out unchanged, as for `write_tags`.
    EmbedCover {
        path: String,
        expect: Expect,
        image: FileContent,
        /// `image/jpeg` or `image/png`.
        #[cfg_attr(feature = "openapi", schema(example = "image/jpeg"))]
        mime_type: String,
    },
    /// Write a whole file that isn't audio: a cover image, a cue sheet, a
    /// rip log. Its folder must exist.
    WriteSidecar {
        path: String,
        content: FileContent,
        /// The file it replaces, if one must be there; `None` when nothing
        /// may be.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        replaces: Option<Expect>,
    },
    /// Move a file into the library's trash, `to`, instead of deleting it.
    /// `to`'s folder must exist, and nothing may be at `to`.
    Trash {
        path: String,
        to: String,
        expect: Expect,
    },
    /// Remove a directory if it is empty. One that isn't is left, and that
    /// isn't a failure: something the plan doesn't know about is there.
    /// It is `done` with the note `not empty, so kept` and `remaining`, the
    /// names of what is still in it, so a job's results say what was left
    /// where.
    Rmdir { path: String },
    /// List everything under the folder `path`, touching nothing: `done`
    /// with [`Survey`], each file's path and hashes, and each symbolic link
    /// or anything else that is neither a file nor a folder, without
    /// hashes. Nothing is skipped (hidden files and `.DS_Store` too), links
    /// aren't followed, and a folder that isn't there is `done` with an
    /// empty survey and the note `nothing there`. The server surveys a
    /// Holding's folder before it plans moving it, to list what the plan
    /// would leave behind: files that aren't the Holding's.
    Survey {
        #[cfg_attr(
            feature = "openapi",
            schema(example = "/srv/music/Utada Hikaru/First Love")
        )]
        path: String,
        /// Files under `path` the server knows already, by their absolute
        /// paths: left out of the survey, so they aren't hashed again.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        known: Vec<String>,
    },
    /// Say what is at `path`, touching nothing: `done` with its hashes if it
    /// is a regular file, or without a file, with the note `nothing there`
    /// or `not a file`. Neither is a refusal, so a job of them goes through
    /// every path: the server compares what was found with what it knows
    /// (verifying a Holding, or settling an operation whose outcome was
    /// lost). One that can't be read is `failed`, and a job of nothing but
    /// these goes on past it too ([`goes_on`]).
    Hash { path: String },
    /// Measure the loudness of FLAC files that are one album, touching
    /// nothing: each file's and the album's (EBU R 128, as ReplayGain 2.0
    /// measures it). `done` with [`Loudness`]. The server works out the
    /// gains from it, and writes them as tags in a job of their own.
    MeasureLoudness {
        /// In album order; each must be what its `expect` says.
        files: Vec<FileToRead>,
    },
    /// Delete what is at `path`, with everything in it: the one operation
    /// that deletes, so it works only inside a library's trash. `path` must
    /// be below a folder named [`TRASH_FOLDER`] (not the folder itself)
    /// whose parent is in the allowed roots; the trash folder and every
    /// folder between it and `path` must be real folders, not symbolic
    /// links; a link at `path` is removed itself, never what it points to,
    /// and so are links inside what is removed; and nothing removed may be
    /// on another filesystem (something mounted inside the trash). Anything
    /// else is refused, with nothing touched. Nothing there is done, with a
    /// note.
    Remove {
        #[cfg_attr(
            feature = "openapi",
            schema(example = "/srv/music/.discurator-trash/2026-11-11T10-20-30Z")
        )]
        path: String,
    },
    /// Walk the tree under `path` (a library's root), touching nothing, and
    /// report every file in it but those `excluded` names and those every
    /// Scan skips ([`crate::scans`]): its hashes, and an audio file's tags
    /// and properties. The files go to the server in
    /// [`ScanBatch`](crate::scans::ScanBatch)es while it walks; `done` with
    /// [`ScanSummary`](crate::scans::ScanSummary), how many it sent, so the
    /// server can tell whether it heard them all.
    ///
    /// The other fields are for finding out what is in a folder that is to
    /// be a Mirror (#1176), and only for an Agent with
    /// [`FEATURE_MIRRORS`](crate::FEATURE_MIRRORS).
    Scan {
        #[cfg_attr(feature = "openapi", schema(example = "/srv/music"))]
        path: String,
        /// The library's Excluded paths: globs relative to `path`
        /// ([`crate::scans::Excluded`]).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        excluded: Vec<String>,
        /// Read no file and send none, only say how many there are, how big
        /// they are, and what tells whether anything changed since
        /// ([`ScanSummary::listing`](crate::scans::ScanSummary::listing)). A
        /// folder that isn't there has none.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        list_only: bool,
        /// The last file, relative to `path`, that an earlier `scan` sent
        /// before it was cut off: go on after that one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after: Option<String>,
    },
    /// Check one disc's track files against its TOC, touching nothing: see
    /// [`crate::checks`]. `done` with a [`RipCheck`](crate::RipCheck), or
    /// with a note and none when the files can't be checked.
    CheckRip {
        /// The disc's tracks, in order, each what its `expect` says.
        files: Vec<FileToRead>,
        /// The TOC from the rip log; `None` to work it out from the tracks'
        /// lengths.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        toc: Option<crate::DiscToc>,
    },
    /// Copy a file to where nothing is, byte for byte: `to`'s folder must
    /// exist. On one filesystem the copy is a hard link to the same file,
    /// which costs no space (every write replaces a file rather than
    /// writing into it, so the two never change together); otherwise it is
    /// copied, and its hash checked against `expect`. For copying a Holding
    /// into another library on the same Agent (#57).
    Copy {
        from: String,
        to: String,
        /// What `from` must be.
        expect: Expect,
    },
    /// Put a copy of a file in place for a Mirror (#441), byte for byte and
    /// always with data of its own: never a hard link, nor blocks shared
    /// with `from`, which would be one copy on one disk under two names.
    /// `to`'s folder must exist. The copy is written beside `to`, read back
    /// and checked against `expect`, and renamed into place, so `to` is
    /// never empty nor half written.
    ///
    /// - The file `expect` says already at `to` is `done`, copying nothing:
    ///   an earlier job stopped after putting it there.
    /// - Nothing at `to` is fine, also with `replaces`.
    /// - Anything else at `to` than `replaces` says is a refusal.
    ///
    /// Only sent to an Agent whose hello has
    /// [`FEATURE_MIRRORS`](crate::FEATURE_MIRRORS): an older one doesn't know
    /// it, and is never sent [`Self::Copy`] instead.
    PlaceCopy {
        from: String,
        to: String,
        /// What `from` must be.
        expect: Expect,
        /// The file at `to` it takes the place of, if one is there.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        replaces: Option<Replaced>,
    },
    /// Send a file to the server's spool for a Transfer to another Agent
    /// (#57): the file must be what `expect` says. The Agent asks the
    /// server how much of it it has ([`TRANSFER_FILE_PATH`]) and sends the
    /// rest, in pieces, so a Transfer cut off part way carries on from
    /// there. `path` is in a library's root, or in the Agent's spool for a
    /// Rip staged there. `done` once the server has it all and its hash
    /// matched, with the file's hashes.
    Upload {
        path: String,
        expect: Expect,
        /// The server's id for the file in the Transfer.
        transfer_file: i64,
        /// Send only what of the file isn't audio ([`metadata_only_size`]),
        /// for a `download` that says so too: a FLAC or MP3 file. The server
        /// can't check that before it is put around the audio. `done` with a
        /// note and no file when it can't be done, as for another format:
        /// the whole file is to be sent. Only for an Agent with
        /// [`FEATURE_METADATA_ONLY`](crate::FEATURE_METADATA_ONLY).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        metadata_only: bool,
    },
    /// Fetch a file of a Transfer from the server's spool to `to`; its folder
    /// must exist. It goes to `.dsc-transfer-<transfer_file>.part` beside
    /// `to` first, which a fetch cut off part way carries on from, and only
    /// into place once its SHA-256 is `sha256`. Nothing may be at `to`, but
    /// for a Mirror the file `replaces` names, which stays until the new one
    /// takes its place in one step, as in `place_copy`: only for an Agent
    /// with [`FEATURE_MIRRORS`](crate::FEATURE_MIRRORS). `done` with the
    /// file's hashes.
    Download {
        transfer_file: i64,
        to: String,
        sha256: Sha256,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        replaces: Option<Replaced>,
        /// The spool has only what of the file isn't audio
        /// ([`metadata_only_size`]): put it around the audio of the file at
        /// `to`, which must be the one `replaces` says, in a new file beside
        /// it, and go on with that as with a file fetched whole. When there
        /// is another file at `to` or none, or the result isn't `sha256`,
        /// nothing is touched and it is `done` with a note and what is at
        /// `to` if that isn't what `replaces` says: the whole file is to be
        /// fetched. Only for an Agent with
        /// [`FEATURE_METADATA_ONLY`](crate::FEATURE_METADATA_ONLY).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        metadata_only: bool,
    },
    /// Remove a Rip's folder from the Agent's spool, `<spool>/<name>`, once
    /// a Transfer has delivered it: only if every file in it is one of
    /// `files` (plain names), with the hashes given. Anything else there,
    /// or a file that changed, refuses it, with nothing touched.
    ClearSpool {
        name: String,
        files: Vec<SpooledFile>,
    },
    /// Remove what a `download` of the Transfer file `transfer_file` to `to`
    /// left when it didn't finish, `.dsc-transfer-<transfer_file>.part`
    /// beside `to`, which no other will carry on from. Only a file of
    /// exactly that name is removed, and `to` itself isn't touched. `done`
    /// with a note when there is none. Only for an Agent with
    /// [`FEATURE_DISCARD_PARTS`](crate::FEATURE_DISCARD_PARTS).
    DiscardPart { transfer_file: i64, to: String },
    /// An operation this side doesn't know, from a newer server. An Agent
    /// refuses a job that has one before carrying out any of it.
    #[serde(other, skip_serializing)]
    Unknown,
}

/// The file an operation puts another one in place of.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "openapi", schema(as = ReplacedFile))]
pub struct Replaced {
    /// What it must be.
    pub expect: Expect,
    /// Where in the library's trash it is kept: its folder must exist, and
    /// nothing else may be there. `None` to let it go, which is refused for
    /// an audio file unless the new one has the same audio: only its tags
    /// or cover are lost then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep: Option<String>,
}

/// A file in a Rip's spool folder, by its name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct SpooledFile {
    pub file: String,
    pub sha256: Sha256,
}

/// The server's path for one file of a Transfer, for its Agents (with
/// their tokens): `GET` says how much of it the server has
/// ([`TransferFileState`]); `PUT …/content?offset=<n>` sends the bytes
/// from `n` on, at most [`TRANSFER_PIECE_BYTES`] at once; `GET
/// …/content` with `Range: bytes=<n>-` fetches them once it has all.
/// `{id}` is the file's id.
pub const TRANSFER_FILE_PATH: &str = "/api/agent/transfer-files/{id}";

/// The most bytes one `PUT` of a Transfer's file sends.
pub const TRANSFER_PIECE_BYTES: usize = 8 << 20;

/// How many bytes go before the metadata of a file sent without its audio:
/// how much of it is from before the audio, as a big-endian number.
pub const METADATA_ONLY_PREFIX: usize = 8;

/// How many bytes are sent of a file of `size` bytes, `audio_bytes` of them
/// audio, with `metadata_only`: [`METADATA_ONLY_PREFIX`], every byte before
/// the audio, and every byte after it. `None` when that isn't less than the
/// file.
pub fn metadata_only_size(size: u64, audio_bytes: u64) -> Option<u64> {
    let sent = size.checked_sub(audio_bytes)? + METADATA_ONLY_PREFIX as u64;
    (sent < size).then_some(sent)
}

/// How much of a Transfer's file the server has.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferFileState {
    /// The size of what is sent, in bytes: the whole file, or what of it
    /// isn't audio.
    pub size: u64,
    /// How many bytes from the start the server has.
    pub received: u64,
    /// The server has it all, and its hash matched.
    pub complete: bool,
}

/// Whether a job of `operations` goes on past one that isn't done, to its
/// last, and fails then: only one that does nothing but [`Operation::Hash`]
/// (#1475). A file the disk can't read says nothing of the others, and no
/// operation relies on an earlier one. In any other job a later operation may
/// rely on what the one that wasn't done was to leave.
pub fn goes_on(operations: &[Operation]) -> bool {
    operations
        .iter()
        .all(|operation| matches!(operation, Operation::Hash { .. }))
}

impl Operation {
    /// Why the whole file has to be sent after all, if that is what
    /// `outcome` says of an `upload` or `download` with `metadata_only`.
    pub fn sends_whole_instead<'a>(&self, outcome: &'a OperationOutcome) -> Option<&'a str> {
        let OperationOutcome::Done { file, note, .. } = outcome else {
            return None;
        };
        let done = match self {
            Self::Upload {
                metadata_only: true,
                ..
            } => file.is_some(),
            Self::Download {
                metadata_only: true,
                sha256,
                ..
            } => file.as_ref().is_some_and(|file| file.sha256 == *sha256),
            _ => true,
        };
        (!done).then(|| note.as_deref().unwrap_or("it couldn't be put together"))
    }

    /// The path the operation leaves a file at, if it leaves one.
    pub fn leaves_file_at(&self) -> Option<&str> {
        match self {
            Self::Move { to, .. }
            | Self::Trash { to, .. }
            | Self::Copy { to, .. }
            | Self::PlaceCopy { to, .. }
            | Self::Download { to, .. } => Some(to),
            Self::WriteTags { path, .. }
            | Self::EmbedCover { path, .. }
            | Self::WriteSidecar { path, .. } => Some(path),
            Self::Mkdir { .. }
            | Self::Rmdir { .. }
            | Self::Survey { .. }
            | Self::Upload { .. }
            | Self::ClearSpool { .. }
            | Self::DiscardPart { .. }
            | Self::Remove { .. }
            | Self::Hash { .. }
            | Self::MeasureLoudness { .. }
            | Self::Scan { .. }
            | Self::CheckRip { .. }
            | Self::Unknown => None,
        }
    }
}

/// A file an operation reads and leaves as it is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct FileToRead {
    pub path: String,
    pub expect: Expect,
}

/// What `measure_loudness` found: each file's loudness, in the order of its
/// `files`, and the album's, measured over every file at once (its gating
/// takes in all of them, so it isn't an average of the files').
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct Loudness {
    pub tracks: Vec<LoudnessMeasure>,
    pub album: LoudnessMeasure,
}

/// The loudness of one file, or of an album.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct LoudnessMeasure {
    /// Integrated loudness in LUFS (EBU R 128, gated); `null` for silence,
    /// which has nothing above the gate to measure.
    #[cfg_attr(feature = "openapi", schema(example = -9.84))]
    pub integrated: Option<f64>,
    /// The largest sample, as a fraction of full scale (1.0 is 0 dBFS).
    #[cfg_attr(feature = "openapi", schema(example = 0.988831))]
    pub sample_peak: f64,
}

// JSON has no NaN, and the Agent never measures one, so equality is total.
impl Eq for LoudnessMeasure {}

/// What a file an operation reads must be, checked before it is touched.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "openapi", schema(as = FileExpectation))]
#[serde(rename_all = "snake_case")]
pub enum Expect {
    /// A regular file with exactly this content: `{"sha256": "…"}`.
    Sha256(Sha256),
    /// The file an earlier operation of the same job left there, as it left
    /// it: `{"written_by": 2}`, the operation's index. For a file the plan
    /// itself writes, whose hash nobody knows until it is written.
    WrittenBy(u32),
}

/// One Vorbis comment.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct VorbisComment {
    /// Printable ASCII without `=`; compared ignoring case.
    #[cfg_attr(feature = "openapi", schema(example = "TITLE"))]
    pub name: String,
    #[cfg_attr(feature = "openapi", schema(example = "Automatic"))]
    pub value: String,
}

impl VorbisComment {
    pub fn new(name: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            value: value.into(),
        }
    }

    /// Whether `name` can be a Vorbis comment's name: printable ASCII
    /// (0x20 to 0x7D) without `=`, and not empty.
    pub fn valid_name(name: &str) -> bool {
        !name.is_empty()
            && name
                .bytes()
                .all(|b| (0x20..=0x7d).contains(&b) && b != b'=')
    }
}

/// The bytes of a file to write.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum FileContent {
    /// In the message, base64-encoded (standard alphabet, padded):
    /// `{"base64": "…"}`.
    Base64(Base64Bytes),
}

impl FileContent {
    /// Content sent in the message.
    pub fn base64(bytes: impl Into<Vec<u8>>) -> Self {
        Self::Base64(Base64Bytes(bytes.into()))
    }

    pub fn bytes(&self) -> &[u8] {
        match self {
            Self::Base64(bytes) => &bytes.0,
        }
    }
}

impl std::fmt::Debug for FileContent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // A cover is megabytes; its size says enough.
        write!(f, "FileContent({} bytes)", self.bytes().len())
    }
}

/// Base64Bytes, as base64 on the wire (standard alphabet, padded).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "openapi", schema(value_type = String, format = Byte))]
#[serde(transparent)]
pub struct Base64Bytes(#[serde(with = "base64_bytes")] pub Vec<u8>);

mod base64_bytes {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&STANDARD.encode(bytes))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
        let text = <std::borrow::Cow<'de, str>>::deserialize(deserializer)?;
        STANDARD
            .decode(text.as_bytes())
            .map_err(serde::de::Error::custom)
    }
}

/// A SHA-256 digest, as 64 lowercase hex digits on the wire.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[cfg_attr(
    feature = "openapi",
    schema(
        value_type = String,
        pattern = "^[0-9a-f]{64}$",
        example = "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08"
    )
)]
pub struct Sha256(pub [u8; 32]);

impl Sha256 {
    /// From 64 hex digits, either case.
    pub fn from_hex(hex: &str) -> Option<Self> {
        let hex = hex.as_bytes();
        if hex.len() != 64 {
            return None;
        }
        let digit = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
        let mut bytes = [0; 32];
        for (byte, [high, low]) in bytes.iter_mut().zip(hex.as_chunks::<2>().0) {
            *byte = digit(*high)? << 4 | digit(*low)?;
        }
        Some(Self(bytes))
    }
}

impl std::fmt::Display for Sha256 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

impl std::fmt::Debug for Sha256 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Sha256({self})")
    }
}

impl Serialize for Sha256 {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Sha256 {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = <std::borrow::Cow<'de, str>>::deserialize(deserializer)?;
        Self::from_hex(&text)
            .ok_or_else(|| serde::de::Error::custom("a SHA-256 digest is 64 hex digits"))
    }
}

/// What a file holds, hashed by the Agent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct FileHashes {
    /// In bytes.
    pub size: u64,
    /// Of the whole file.
    pub sha256: Sha256,
    /// Of the encoded audio alone, without the tags and pictures, so writing
    /// them must leave this as it was: a FLAC file's audio frames (every
    /// byte after its metadata blocks), an MP3's MPEG frames (without its
    /// ID3v2, ID3v1 and APE tags), an MP4's `mdat` boxes, an Ogg stream's
    /// audio packets (after its header packets). `None` for a file in none
    /// of those formats, or one whose container doesn't parse: then only
    /// `sha256`, of the whole file, says what it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_sha256: Option<Sha256>,
    /// The audio format the Agent found in it, by its content: one of those
    /// it tags, measures and hashes the audio of. `None` for anything else
    /// (another audio format, kept as it is, or not audio at all). An Agent
    /// before 1.3 never sends it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<AudioFormat>,
    /// How many bytes that audio is, for a format that has it in one piece
    /// (FLAC, MP3); `None` for others, and from an Agent before 1.9.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_bytes: Option<u64>,
}

/// The most entries a [`Survey`] lists; it says when there were more.
pub const SURVEY_ENTRIES_MAX: usize = 1_000;

/// The most names an `rmdir` that kept a folder lists in `remaining`.
pub const REMAINING_MAX: usize = 100;

/// What [`Operation::Survey`] found under a folder.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct Survey {
    /// In name order, at most [`SURVEY_ENTRIES_MAX`].
    pub entries: Vec<SurveyEntry>,
    /// There were more than [`SURVEY_ENTRIES_MAX`]: the rest aren't listed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

/// One thing a survey found: a file, with its hashes, or something else.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct SurveyEntry {
    /// Absolute, as the operation's `path` and the names below it.
    pub path: String,
    pub kind: EntryKind,
    /// A file's, read now. `None` for anything else, or a file that
    /// couldn't be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hashes: Option<FileHashes>,
}

/// What a survey found at a path.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    /// A regular file.
    File,
    /// A symbolic link, not followed.
    Link,
    /// Anything else: a socket, a device, a pipe.
    Other,
    /// A kind this side doesn't know, from a newer peer.
    #[serde(other)]
    Unknown,
}

/// An audio format the Agent tags, measures and hashes the audio of (#500).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum AudioFormat {
    Flac,
    /// MPEG audio, layer III, with ID3v2 tags.
    Mp3,
    /// MPEG-4 audio, AAC or ALAC, with iTunes-style atoms.
    Mp4,
    /// Vorbis in Ogg, with Vorbis comments.
    OggVorbis,
    /// Opus in Ogg, with Vorbis comments.
    Opus,
}

impl AudioFormat {
    /// What its audio hash covers, as the server records it.
    pub fn audio_hash(self) -> &'static str {
        match self {
            Self::Flac => "flac_frames",
            Self::Mp3 => "mpeg_frames",
            Self::Mp4 => "mp4_mdat",
            Self::OggVorbis | Self::Opus => "ogg_packets",
        }
    }
}

/// After each operation: how it ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobProgress {
    pub job_id: JobId,
    /// Its index in [`Job::operations`].
    pub operation: u32,
    pub outcome: OperationOutcome,
}

/// How one operation ended, tagged with its `status`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum OperationOutcome {
    /// It was carried out, or there was nothing to do.
    Done {
        /// The file it left (written, moved or trashed). A file written is
        /// hashed as read back from the disk; a file renamed into place
        /// (a move or trash on one filesystem) has the hashes its content
        /// was checked against just before the rename, which doesn't
        /// change it. A move across filesystems hashes the copy.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        file: Option<FileHashes>,
        /// Why nothing was done, when nothing was: `already a directory`,
        /// `not empty, so kept`; and for `hash`, `nothing there` or `not a
        /// file`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
        /// What `measure_loudness` measured. Boxed: most outcomes have
        /// none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        loudness: Option<Box<Loudness>>,
        /// What `scan` sent: how many files, in how many bytes. Boxed, as
        /// `loudness` is.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scanned: Option<Box<crate::scans::ScanSummary>>,
        /// What `check_rip` found.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rip_check: Option<Box<crate::RipCheck>>,
        /// What `survey` found. Boxed, as `loudness` is.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        surveyed: Option<Box<Survey>>,
        /// For an `rmdir` that kept its folder: the names of what is still
        /// in it, at most [`REMAINING_MAX`] (in name order; the note says
        /// how many there are in all when there are more).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        remaining: Vec<String>,
    },
    /// What it expected wasn't there (a file changed or missing, something
    /// in the way, a path outside the allowed roots). Nothing was touched.
    Refused { message: String },
    /// Writing tags or a cover changed the file's audio. The new file was
    /// discarded and the old one kept, untouched.
    Corrupted {
        message: String,
        /// The audio hash before, and what the new file's would have been.
        expected: Sha256,
        found: Sha256,
    },
    /// It went wrong part way (a full disk, an unreadable file). Whatever it
    /// was writing was removed; the file it was replacing is as it was.
    Failed { message: String },
    /// A status this side doesn't know, from a newer peer.
    #[serde(other, skip_serializing)]
    Unknown,
}

impl OperationOutcome {
    pub fn done(file: Option<FileHashes>) -> Self {
        Self::Done {
            file,
            note: None,
            loudness: None,
            scanned: None,
            rip_check: None,
            surveyed: None,
            remaining: Vec::new(),
        }
    }

    pub fn noted(note: impl Into<String>) -> Self {
        Self::Done {
            file: None,
            note: Some(note.into()),
            loudness: None,
            scanned: None,
            rip_check: None,
            surveyed: None,
            remaining: Vec::new(),
        }
    }

    pub fn scanned(summary: crate::scans::ScanSummary) -> Self {
        Self::Done {
            file: None,
            note: None,
            loudness: None,
            scanned: Some(Box::new(summary)),
            rip_check: None,
            surveyed: None,
            remaining: Vec::new(),
        }
    }

    pub fn checked(check: crate::RipCheck) -> Self {
        Self::Done {
            file: None,
            note: None,
            loudness: None,
            scanned: None,
            rip_check: Some(Box::new(check)),
            surveyed: None,
            remaining: Vec::new(),
        }
    }

    pub fn measured(loudness: Loudness) -> Self {
        Self::Done {
            file: None,
            note: None,
            loudness: Some(Box::new(loudness)),
            scanned: None,
            rip_check: None,
            surveyed: None,
            remaining: Vec::new(),
        }
    }

    pub fn surveyed(survey: Survey, note: Option<String>) -> Self {
        Self::Done {
            file: None,
            note,
            loudness: None,
            scanned: None,
            rip_check: None,
            surveyed: Some(Box::new(survey)),
            remaining: Vec::new(),
        }
    }

    /// An `rmdir` that kept its folder, which still has `remaining`.
    pub fn kept(note: impl Into<String>, remaining: Vec<String>) -> Self {
        Self::Done {
            file: None,
            note: Some(note.into()),
            loudness: None,
            scanned: None,
            rip_check: None,
            surveyed: None,
            remaining,
        }
    }

    pub fn is_done(&self) -> bool {
        matches!(self, Self::Done { .. })
    }

    /// What went wrong, for one that isn't done.
    pub fn message(&self) -> Option<&str> {
        match self {
            Self::Refused { message }
            | Self::Corrupted { message, .. }
            | Self::Failed { message } => Some(message),
            Self::Done { .. } => None,
            Self::Unknown => Some("an outcome this side doesn't know"),
        }
    }
}

/// At the end of a job.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobFinished {
    pub job_id: JobId,
    pub outcome: JobOutcome,
}

/// How a job ended, tagged with its `status`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum JobOutcome {
    /// Every operation is done.
    Succeeded,
    /// It stopped at an operation that wasn't done, or couldn't start.
    Failed { message: String },
    /// A [`Command::CancelJob`](crate::Command::CancelJob) stopped it
    /// between two operations.
    Cancelled,
    /// A status this side doesn't know, from a newer peer.
    #[serde(other)]
    Unknown,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ServerMessage;

    #[test]
    fn only_a_job_that_does_nothing_but_hash_goes_on() {
        let hash = |path: &str| Operation::Hash {
            path: path.to_owned(),
        };
        assert!(goes_on(&[hash("/srv/music/a"), hash("/srv/music/b")]));
        let rmdir = Operation::Rmdir {
            path: "/srv/music/A".to_owned(),
        };
        assert!(!goes_on(&[rmdir, hash("/srv/music/a")]));
        // Not one that reads in other ways either: a survey's or a check's
        // end is settled by how far it got.
        let survey = Operation::Survey {
            path: "/srv/music/A".to_owned(),
            known: Vec::new(),
        };
        assert!(!goes_on(&[hash("/srv/music/a"), survey]));
        assert!(!goes_on(&[hash("/srv/music/a"), Operation::Unknown]));
    }

    #[test]
    fn a_job_message_is_its_operations_and_at_most_the_overhead() {
        let operations = vec![Operation::WriteSidecar {
            path: "/srv/music/a".to_owned(),
            content: FileContent::base64(vec![0; 1000]),
            replaces: None,
        }];
        let plan = serde_json::to_vec(&operations).unwrap().len();
        let message = serde_json::to_vec(&ServerMessage::Job(Job {
            job_id: JobId(i64::MIN),
            operations,
        }))
        .unwrap()
        .len();
        assert!(message > plan);
        assert!(message - plan <= JOB_MESSAGE_OVERHEAD, "{}", message - plan);
    }
}
