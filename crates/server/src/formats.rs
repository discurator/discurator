//! Formats: what kind of medium each Medium of a Release is, as published.
//!
//! A Release can mix them (a vinyl record with a bonus CD, a CD with a
//! Blu-ray), so the Format belongs to the Medium, and a Disc's is its
//! Medium's (ADR 0009). Only CD Discs can be ripped.
//!
//! The sources name far more formats than Discurator tells apart:
//! MusicBrainz has `12" Vinyl`, `Enhanced CD`, `Hybrid SACD`, `DVD-Audio`…,
//! Discogs `CDr`, `Blu-ray-R`, `File`…. [`from_musicbrainz`] and
//! [`from_discogs`] map each to one of the seven through a table, and
//! anything they don't know is [`Format::Other`].
//!
//! A medium a CD drive can read as audio is a CD: every CD variant, a
//! hybrid SACD (by its CD layer), and the CD side of a DualDisc or DVDplus.
//! A single-layer SACD, a data CD and a video CD aren't.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// What kind of medium a Medium is.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, ToSchema, sqlx::Type,
)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "medium_format", rename_all = "snake_case")]
#[schema(as = MediumFormat)]
pub enum Format {
    /// A compact disc of any kind a CD drive reads as audio: the only
    /// Format whose Discs can be ripped.
    #[default]
    Cd,
    /// A vinyl record: an LP, a 7" or 10" single, a flexi-disc.
    Vinyl,
    Cassette,
    Dvd,
    BluRay,
    /// Files: a download, a USB stick, a download card.
    DigitalMedia,
    /// Anything else, or a format the source named that Discurator doesn't
    /// know.
    Other,
}

impl Format {
    /// Every Format, in the order a form lists them.
    pub const ALL: [Self; 7] = [
        Self::Cd,
        Self::Vinyl,
        Self::Cassette,
        Self::Dvd,
        Self::BluRay,
        Self::DigitalMedia,
        Self::Other,
    ];

    /// Its name, for people.
    pub fn name(self) -> &'static str {
        match self {
            Self::Cd => "CD",
            Self::Vinyl => "Vinyl",
            Self::Cassette => "Cassette",
            Self::Dvd => "DVD",
            Self::BluRay => "Blu-ray",
            Self::DigitalMedia => "Digital media",
            Self::Other => "Other",
        }
    }

    /// Whether a Disc of this Format can be ripped.
    pub fn rippable(self) -> bool {
        self == Self::Cd
    }
}

/// MusicBrainz's medium formats, by name, and what each is here. Names
/// compare ignoring case. Migration `20261119111518_medium_format.sql` has a copy
/// of this table as it was then, to fill the Media that existed.
const MUSICBRAINZ: &[(&str, Format)] = &[
    ("CD", Format::Cd),
    ("8cm CD", Format::Cd),
    ("Blu-spec CD", Format::Cd),
    ("Blu-spec CD2", Format::Cd),
    ("CD+G", Format::Cd),
    ("CD-R", Format::Cd),
    ("CDV", Format::Cd),
    ("Copy Control CD", Format::Cd),
    ("DTS CD", Format::Cd),
    ("DualDisc", Format::Cd),
    ("DualDisc (CD side)", Format::Cd),
    ("DVDplus", Format::Cd),
    ("DVDplus (CD side)", Format::Cd),
    ("Enhanced CD", Format::Cd),
    ("HDCD", Format::Cd),
    ("HQCD", Format::Cd),
    ("Hybrid SACD", Format::Cd),
    ("Hybrid SACD (CD layer)", Format::Cd),
    ("Minimax CD", Format::Cd),
    ("Mixed Mode CD", Format::Cd),
    ("SHM-CD", Format::Cd),
    ("UHQCD", Format::Cd),
    ("Vinyl", Format::Vinyl),
    ("7\" Vinyl", Format::Vinyl),
    ("10\" Vinyl", Format::Vinyl),
    ("12\" Vinyl", Format::Vinyl),
    ("Flexi-disc", Format::Vinyl),
    ("7\" Flexi-disc", Format::Vinyl),
    ("Cassette", Format::Cassette),
    ("Microcassette", Format::Cassette),
    ("DVD", Format::Dvd),
    ("DVD-Audio", Format::Dvd),
    ("DVD-Video", Format::Dvd),
    ("DVD-R Video", Format::Dvd),
    ("DualDisc (DVD side)", Format::Dvd),
    ("DualDisc (DVD-Audio side)", Format::Dvd),
    ("DualDisc (DVD-Video side)", Format::Dvd),
    ("DVDplus (DVD side)", Format::Dvd),
    ("DVDplus (DVD-Audio side)", Format::Dvd),
    ("DVDplus (DVD-Video side)", Format::Dvd),
    ("Blu-ray", Format::BluRay),
    ("Blu-ray-R", Format::BluRay),
    ("Digital Media", Format::DigitalMedia),
    ("Download Card", Format::DigitalMedia),
    ("USB Flash Drive", Format::DigitalMedia),
    ("SD Card", Format::DigitalMedia),
    ("slotMusic", Format::DigitalMedia),
];

/// A MusicBrainz medium's format as a [`Format`]. A medium without one is
/// a CD, as MusicBrainz's own listings assume; one it names that the table
/// doesn't know is Other.
pub fn from_musicbrainz(format: Option<&str>) -> Format {
    match format.map(str::trim).filter(|format| !format.is_empty()) {
        None => Format::Cd,
        Some(format) => MUSICBRAINZ
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(format))
            .map_or(Format::Other, |(_, ours)| *ours),
    }
}

/// Discogs' format names, and what each is here. Names compare ignoring
/// case. `SACD` and `Hybrid` depend on their descriptions
/// ([`from_discogs`]). The migration has a copy, as [`MUSICBRAINZ`] does.
const DISCOGS: &[(&str, Format)] = &[
    ("CD", Format::Cd),
    ("CDr", Format::Cd),
    ("CDV", Format::Cd),
    ("Vinyl", Format::Vinyl),
    ("Flexi-disc", Format::Vinyl),
    ("Lathe Cut", Format::Vinyl),
    ("Cassette", Format::Cassette),
    ("Microcassette", Format::Cassette),
    ("DVD", Format::Dvd),
    ("DVDr", Format::Dvd),
    ("Blu-ray", Format::BluRay),
    ("Blu-ray-R", Format::BluRay),
    ("Ultra HD Blu-ray", Format::BluRay),
    ("File", Format::DigitalMedia),
    ("Memory Stick", Format::DigitalMedia),
];

/// Formats that aren't a medium of their own: Discogs uses them for the
/// packaging of a set.
pub const DISCOGS_NOT_MEDIA: &[&str] = &["All Media", "Box Set"];

/// A Discogs format's name, with its descriptions, as a [`Format`]. A
/// `SACD` described as `Hybrid` has a CD layer, so it is a CD; a `Hybrid`
/// (Discogs' name for a DualDisc and the like) is a CD too, by its CD side.
pub fn from_discogs(name: &str, descriptions: &[String]) -> Format {
    let name = name.trim();
    if name.eq_ignore_ascii_case("SACD") {
        return if descriptions
            .iter()
            .any(|description| description.trim().eq_ignore_ascii_case("Hybrid"))
        {
            Format::Cd
        } else {
            Format::Other
        };
    }
    if name.eq_ignore_ascii_case("Hybrid") {
        return Format::Cd;
    }
    DISCOGS
        .iter()
        .find(|(known, _)| known.eq_ignore_ascii_case(name))
        .map_or(Format::Other, |(_, ours)| *ours)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn musicbrainz_formats_map_to_ours() {
        assert_eq!(from_musicbrainz(Some("CD")), Format::Cd);
        assert_eq!(from_musicbrainz(Some("enhanced cd")), Format::Cd);
        assert_eq!(from_musicbrainz(Some("Hybrid SACD")), Format::Cd);
        assert_eq!(from_musicbrainz(Some("SACD")), Format::Other);
        assert_eq!(from_musicbrainz(Some("12\" Vinyl")), Format::Vinyl);
        assert_eq!(from_musicbrainz(Some("DVD-Audio")), Format::Dvd);
        assert_eq!(from_musicbrainz(Some("Blu-ray")), Format::BluRay);
        assert_eq!(
            from_musicbrainz(Some("Digital Media")),
            Format::DigitalMedia
        );
        assert_eq!(from_musicbrainz(Some("Cassette")), Format::Cassette);
        assert_eq!(from_musicbrainz(Some("Wax Cylinder")), Format::Other);
        assert_eq!(from_musicbrainz(None), Format::Cd);
        assert_eq!(from_musicbrainz(Some(" ")), Format::Cd);
    }

    #[test]
    fn discogs_formats_map_to_ours() {
        let none: &[String] = &[];
        assert_eq!(from_discogs("CD", none), Format::Cd);
        assert_eq!(from_discogs("CDr", none), Format::Cd);
        assert_eq!(
            from_discogs("Vinyl", &["LP".into(), "12\"".into()]),
            Format::Vinyl
        );
        assert_eq!(from_discogs("SACD", &["Hybrid".into()]), Format::Cd);
        assert_eq!(
            from_discogs("SACD", &["Multichannel".into()]),
            Format::Other
        );
        assert_eq!(from_discogs("File", &["FLAC".into()]), Format::DigitalMedia);
        assert_eq!(from_discogs("Blu-ray", none), Format::BluRay);
        assert_eq!(from_discogs("Laserdisc", none), Format::Other);
    }

    #[test]
    fn only_cds_can_be_ripped() {
        let rippable: Vec<Format> = Format::ALL.into_iter().filter(|f| f.rippable()).collect();
        assert_eq!(rippable, [Format::Cd]);
    }
}
