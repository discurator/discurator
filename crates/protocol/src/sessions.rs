//! Rip sessions: ripping one Disc in one Drive, from inserting it to the
//! finished files (GLOSSARY: Rip session). Each Drive runs at most one at a
//! time, so an Agent with several Drives rips on all of them at once.
//!
//! 1. The Agent says what is in each Drive ([`DiscReport`],
//!    `AgentMessage::Disc`): a disc it has read the TOC of, or none. It
//!    reports every Drive's after each welcome, and again whenever a disc
//!    goes in or comes out, or an empty Drive's tray opens or closes.
//! 2. The server matches the disc to Discs by its MusicBrainz disc ID, and a
//!    User picks the Disc and where the Rip goes. The server then sends
//!    [`StartRip`] (`Command::StartRip`), which the Agent answers once the
//!    Rip has started, or failed to.
//! 3. While it rips, the Agent sends [`RipProgress`] (`AgentMessage::
//!    RipProgress`), at most about once a second per Drive.
//! 4. A Rip that finishes is a `RipReport` (`AgentMessage::Rip`, the
//!    `rips` module), staged as [`StartRip::staging`] says. One that doesn't
//!    is a [`RipEnded`] (`AgentMessage::RipEnded`): cancelled
//!    (`Command::CancelRip`) or failed.
//!
//! All of them name the Drive by its [`DriveTarget`], and the Rip by the
//! Disc's id, since a Drive rips one Disc at a time.

use serde::{Deserialize, Serialize};

use crate::DriveTarget;

/// What is in a Drive.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscReport {
    pub drive: DriveTarget,
    /// The disc the Agent read, or `None` for an empty Drive (or one whose
    /// disc can't be read: no audio, or not a CD).
    pub disc: Option<InsertedDisc>,
    /// Whether the Drive's tray is open (#438). An Agent older than this
    /// sends none, which is [`Tray::Unknown`]; a server older than it
    /// ignores it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tray: Option<Tray>,
}

/// A Drive's tray, as the drive says (Linux's `CDROM_DRIVE_STATUS`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tray {
    Open,
    Closed,
    /// The drive can't tell, or isn't ready to (a USB drive spinning up),
    /// or a newer Agent said something this one doesn't know.
    #[default]
    #[serde(other)]
    Unknown,
}

/// A disc in a Drive, as its TOC and Q subchannel describe it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InsertedDisc {
    /// Its MusicBrainz disc ID: 28 characters.
    pub musicbrainz_id: String,
    /// Its TOC as MusicBrainz takes it (`?toc=`): the first and last audio
    /// track numbers, the audio's lead-out and each audio track's start, in
    /// sectors from the start of the lead-in, separated by `+`.
    pub toc: String,
    /// The audio tracks' numbers.
    pub tracks: Vec<u8>,
    /// Audio before track 1 (a hidden track one): its length in sectors.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub htoa_sectors: Option<u32>,
    /// The Media Catalog Number, usually the barcode, if the disc has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcn: Option<String>,
    /// The tracks' ISRCs, for those that have one, in track order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub isrcs: Vec<TrackIsrc>,
    /// Its CD-TEXT, if it has any (#819): the first language's, in ISO
    /// 8859-1. Never sent by an Agent older than it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cd_text: Option<CdText>,
}

/// A disc's CD-TEXT: the album's fields, and each track's that has any.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct CdText {
    #[serde(default)]
    pub album: CdTextFields,
    /// In track order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tracks: Vec<TrackCdText>,
}

/// CD-TEXT's fields for the album or a track; each may be missing.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct CdTextFields {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub performer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub songwriter: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub composer: Option<String>,
}

/// One track's CD-TEXT.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct TrackCdText {
    pub track: u8,
    #[serde(flatten)]
    pub fields: CdTextFields,
}

/// A track's ISRC.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackIsrc {
    pub track: u8,
    pub isrc: String,
}

/// Rip the disc in a Drive (`Command::StartRip`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StartRip {
    pub drive: DriveTarget,
    /// The Disc it is, by its id on the server: the `RipReport`'s `disc_id`.
    pub disc_id: i64,
    /// The Drive's read offset, in samples.
    pub read_offset: i32,
    /// The disc's MusicBrainz disc ID as the server last heard it, so the
    /// Agent refuses to rip a disc that has changed since.
    pub musicbrainz_id: String,
    /// Where to stage the files.
    pub staging: Staging,
    /// The audio tracks to rip; every one when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tracks: Vec<u8>,
    /// How to read the Drive: its read settings and usual rates. `None` from
    /// a server older than this field: the Agent then uses its defaults.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reading: Option<Reading>,
}

/// How a Drive reads a disc (`StartRip::reading`): the speed to ask it for
/// before every pass, and what makes a pass slow enough to ask again.
///
/// A stretch of clean reading is slow when it reads under
/// `slow_below_percent` of the Drive's [`UsualRate`] where it is. Where the
/// Drive has no usual rate yet (not enough history there), or the percent is
/// `None`, it is slow under `slow_below_times` at the start of the disc,
/// scaled up with the radius further out. With neither, nothing is slow.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Reading {
    /// The speed to ask for: `none`, `full`, `max`, `drive`, or times 1× from
    /// 1 to 370 (the Agent's `disc::Speed`). One the Agent doesn't know
    /// reads as its default, `max`.
    pub speed: String,
    /// The share of the usual rate, in percent from 1 to 100, under which a
    /// stretch is slow.
    #[serde(default)]
    pub slow_below_percent: Option<u8>,
    /// The lower limit without a usual rate, in times 1× at the start of the
    /// disc.
    #[serde(default)]
    pub slow_below_times: Option<f64>,
    /// The Drive's usual rates, by position, in order: only where its
    /// history is enough to go by.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub usual: Vec<UsualRate>,
    /// What the native engine last detected about the Drive (#815), if
    /// anything.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub features: Option<Box<crate::DriveFeatures>>,
    /// How to treat its cache and its C2 pointers: as detected, unless a
    /// User set otherwise. Absent from an older server: as detected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache: Option<crate::CacheSetting>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub c2: Option<crate::C2Setting>,
}

/// How fast a Drive usually reads clean audio in a band of the disc: the
/// median of the rates its recent Rips measured there.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct UsualRate {
    /// The band's sectors, `start..end`, as the drive numbers them (a
    /// `ReadRate`'s `start`).
    pub start: u32,
    pub end: u32,
    /// The rate, in times 1×.
    pub times: f64,
}

/// Where a Rip's files are staged, tagged with its `kind`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Staging {
    /// In a Media library on this Agent: `<root>/.discurator-staging/<name>`
    /// (`rips::STAGING_FOLDER`), reported as the `RipReport`'s `staged`.
    Library {
        media_library_id: i64,
        /// The library's root, absolute, inside the Agent's allowed roots.
        root: String,
        /// The Rip's own folder: one level, a plain name.
        name: String,
    },
    /// In the Agent's spool, `<spool>/<name>`, for a library elsewhere
    /// (#57 transfers it).
    Spool {
        name: String,
        /// The library on another Agent the Rip is for, reported back as
        /// the `RipReport`'s `spooled`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        media_library_id: Option<i64>,
    },
    /// A kind this side doesn't know, from a newer peer. Refused.
    #[serde(other)]
    Unknown,
}

/// How far a Rip has got (`AgentMessage::RipProgress`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RipProgress {
    pub drive: DriveTarget,
    pub disc_id: i64,
    /// The track being read: 0 for a hidden track one.
    pub track: u8,
    pub pass: RipPass,
    /// Sectors of this pass of this track done, and in all.
    pub done: u32,
    pub total: u32,
    /// Tracks finished, and to rip in all (a hidden track one counted).
    pub tracks_done: u32,
    pub tracks_total: u32,
    /// Read errors so far, in the tracks finished: the stretches of audio
    /// no two clean reads agreed on (`Unreadable`, `Unverified`,
    /// `Inconsistent`). `None` from an Agent too old to count them (#762).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_errors: Option<u32>,
    /// Sectors read again so far, in the tracks finished: each reread of a
    /// chunk the test and copy passes disagreed on, at its length. `None`
    /// from an Agent too old to count them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reread_sectors: Option<u32>,
}

/// A running Rip's log so far (`AgentMessage::RipLog`, #762): the whole
/// text, which only grows while the Rip runs, so a lost one is made good
/// by the next. Sent when a track finishes, at most once a second per
/// Drive. The log of record is the Rip report's.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RipLog {
    pub drive: DriveTarget,
    pub disc_id: i64,
    /// The log so far: its head (the Agent, Drive, disc and how it is
    /// read), then each track finished, as the Rip's log has them, without
    /// the databases' matches, which come with the report.
    pub log: String,
}

/// Which pass over a track a Rip is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RipPass {
    Test,
    Copy,
    /// Reading again the chunks the test and copy passes disagreed on.
    Reread,
    /// A pass this side doesn't know, from a newer peer.
    #[serde(other)]
    Unknown,
}

/// A Rip that ended without a `RipReport` (`AgentMessage::RipEnded`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RipEnded {
    pub drive: DriveTarget,
    pub disc_id: i64,
    pub outcome: RipEndOutcome,
}

/// Why a Rip ended without a report, tagged with its `status`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum RipEndOutcome {
    /// A `Command::CancelRip` stopped it. What it had staged is removed.
    Cancelled,
    /// It couldn't go on: a read, an encoding or a file failed. The message
    /// says why, for people.
    Failed { message: String },
    /// A status this side doesn't know, from a newer peer.
    #[serde(other)]
    Unknown,
}
