//! Checking files a Scan found against the disc they were ripped from, for
//! an Imported Rip (ADR 0011, GLOSSARY: Imported Rip).
//!
//! An [`Operation::CheckRip`](crate::Operation::CheckRip) names one disc's
//! track files, in track order, and the disc's TOC: from its ripper's log,
//! or `None` for the Agent to work it out from the tracks' lengths (right
//! for a plain audio CD ripped with its gaps appended to the track before).
//! The Agent decodes each track to 16-bit stereo PCM, works out its CRC32
//! (as rippers' logs have it, and leaving out the samples that are zero in
//! both channels) and its AccurateRip and CTDB checksums, with the code it
//! rips with, and looks the TOC up in both databases. It touches nothing.
//!
//! It is `done` with a [`RipCheck`], or, when the files aren't CD audio or
//! don't fit the TOC, `done` with a note saying why and no check: the album
//! is then "not verified", never guessed.

use serde::{Deserialize, Serialize};

use crate::RipVerification;

/// A disc's table of contents, in sectors from sector 0 (the first after
/// the lead-in's 150): what a rip log's TOC lists.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct DiscToc {
    /// Every track, in order, its number and first sector.
    pub tracks: Vec<TocEntry>,
    /// The lead-out's first sector.
    pub lead_out: u32,
}

/// One track of a [`DiscToc`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct TocEntry {
    pub number: u8,
    pub start: u32,
    /// A data track (a CD-Extra's last, or a mixed-mode disc's first).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub data: bool,
}

/// What checking a disc's files found.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct RipCheck {
    /// The TOC checked against: the one given, or the one the tracks'
    /// lengths make.
    pub toc: DiscToc,
    /// Each file's track, in order.
    pub tracks: Vec<CheckedTrack>,
    /// The tracks' AccurateRip and CTDB checksums and matches, and both
    /// lookups. Every track's `clean` is false: whether test and copy
    /// agreed is the log's to say, which the server reads.
    pub verification: RipVerification,
}

/// One track's file, decoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct CheckedTrack {
    pub number: u8,
    /// Stereo samples.
    pub samples: u64,
    /// The CRC32 of its audio, 16-bit little-endian stereo: EAC's Copy CRC
    /// and XLD's CRC32 hash.
    pub crc32: u32,
    /// The same, leaving out samples that are zero in both channels: XLD's
    /// "skip zero", EAC's with null samples left out.
    pub crc32_skip_zero: u32,
}
