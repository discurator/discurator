//! Detecting whether a drive reads outside the program area (#821, ADR
//! 0019): the lead-in, before sector 0, and the lead-out, from the TOC's
//! lead-out on.
//!
//! With a read offset, a few samples at the very start or end of the disc
//! are read from outside the program area: before sector 0 for a negative
//! offset, past the lead-out for a positive one. Most drives refuse that
//! (ILLEGAL REQUEST, LBA out of range), and the rip pipeline makes those
//! samples silence, as AccurateRip expects. Some drives read them.
//!
//! **How.** For each side, one READ CD of CD-DA reads [`SECTORS`] sectors
//! outside and as many inside, across the boundary, as the rip pipeline
//! will read them. The drive overreads that side when it answers, and
//! what it gives for the sectors outside is the disc's, not a repeat:
//!
//! - **The audio.** A sector outside that isn't silence, and is the same as
//!   one of the sectors inside or another one outside, is a repeat: some
//!   drives answer a read past the end with the last sector they read.
//!   Real audio is never the same byte for byte from one sector to another.
//! - **The Q subchannel.** Silence proves nothing, and the lead-in and the
//!   lead-out are mostly silence, so the same sectors are read again with
//!   the raw P-W subchannel. A good Q frame of a sector well outside (more
//!   than [`LAG`] sectors from the boundary, for a drive whose subchannel is
//!   a few sectors off its audio) that names a track of the program area is
//!   a repeat: the lead-in's frames are track 00's, and the lead-out's track
//!   AAh's. A drive that refuses the subchannel there, or returns frames
//!   whose CRC fails, is judged on its audio alone.
//!
//! A side the disc doesn't allow isn't tried: the lead-in when the audio
//! doesn't start at sector 0 (a data track first), and the lead-out when the
//! audio doesn't end at it (a CD-Extra, whose data session follows). Any
//! other refusal or error counts as no; only a missing disc is an error.

use std::ops::Range;

use crate::{
    Drive, Error, Transport,
    mmc::{ReadCd, SECTOR_BYTES, SubchannelSelection},
    subcode::{crc_ok, q_from_raw},
};

/// The sectors read on each side of the boundary, and so the most outside
/// the program area the rip pipeline reads: 5,880 samples, more than any
/// drive's read offset.
pub const SECTORS: u32 = 10;

/// Sectors next to the boundary whose Q isn't judged, as a drive's
/// subchannel can be a few sectors off its audio.
pub const LAG: u32 = 4;

/// What [`detect`] found.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OverreadDetection {
    /// It reads the [`SECTORS`] before sector 0.
    pub lead_in: bool,
    /// It reads the [`SECTORS`] from the lead-out on.
    pub lead_out: bool,
}

impl std::fmt::Display for OverreadDetection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match (self.lead_in, self.lead_out) {
            (true, true) => "into the lead-in and the lead-out",
            (true, false) => "into the lead-in only",
            (false, true) => "into the lead-out only",
            (false, false) => "none",
        })
    }
}

/// Which side of the program area.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    LeadIn,
    LeadOut,
}

/// Detect whether the drive reads into the lead-in and the lead-out of the
/// disc whose audio is the sectors `audio` and whose lead-out starts at
/// `lead_out`.
pub fn detect<T: Transport>(
    drive: &mut Drive<T>,
    audio: Range<i32>,
    lead_out: i32,
) -> Result<OverreadDetection, Error> {
    // Too short a disc to have sectors inside to compare with.
    if audio.end - audio.start < SECTORS as i32 {
        return Ok(OverreadDetection::default());
    }
    Ok(OverreadDetection {
        lead_in: audio.start == 0 && reads(drive, Side::LeadIn, 0)?,
        lead_out: audio.end == lead_out && reads(drive, Side::LeadOut, lead_out)?,
    })
}

/// Whether the drive reads the [`SECTORS`] outside `boundary` on `side`.
fn reads<T: Transport>(drive: &mut Drive<T>, side: Side, boundary: i32) -> Result<bool, Error> {
    let start = boundary - SECTORS as i32;
    let count = 2 * SECTORS;
    let audio = match drive.read_cd(&ReadCd::audio(start, count)) {
        Ok(answer) => answer.value.audio,
        Err(error) if error.is_no_medium() => return Err(error),
        Err(_) => return Ok(false),
    };
    if audio.len() != count as usize * SECTOR_BYTES {
        return Ok(false);
    }
    let sectors: Vec<&[u8]> = audio.chunks(SECTOR_BYTES).collect();
    // The sectors outside, and those inside.
    let (outside, inside) = match side {
        Side::LeadIn => (&sectors[..SECTORS as usize], &sectors[SECTORS as usize..]),
        Side::LeadOut => (&sectors[SECTORS as usize..], &sectors[..SECTORS as usize]),
    };
    let silent = |sector: &[u8]| sector.iter().all(|&byte| byte == 0);
    for (at, sector) in outside.iter().enumerate() {
        if silent(sector) {
            continue;
        }
        let elsewhere = inside.iter().any(|other| other == sector)
            || outside
                .iter()
                .enumerate()
                .any(|(other_at, other)| other_at != at && other == sector);
        if elsewhere {
            return Ok(false);
        }
    }
    let read = ReadCd {
        subchannel: SubchannelSelection::Raw,
        ..ReadCd::audio(start, count)
    };
    let subchannel = match drive.read_cd(&read) {
        Ok(answer) => answer.value.subchannel.unwrap_or_default(),
        Err(error) if error.is_no_medium() => return Err(error),
        Err(_) => Vec::new(),
    };
    let frames = subchannel.as_chunks::<96>().0;
    for (at, frame) in frames.iter().enumerate() {
        let lba = start + at as i32;
        let distance = match side {
            Side::LeadIn => boundary - lba,
            Side::LeadOut => lba - boundary + 1,
        };
        if distance <= LAG as i32 {
            continue;
        }
        let q = q_from_raw(&frame[..]);
        // ADR 1, a position: track 00 is the lead-in, AAh the lead-out.
        if crc_ok(&q) && q[0] & 0x0f == 1 && q[1] != 0x00 && q[1] != 0xaa {
            return Ok(false);
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::{Overread, Profile, SimDisc, SimDrive};

    fn disc() -> SimDisc {
        let mut disc = SimDisc::audio_disc(&[0], 4_500, Vec::new());
        // Audio that differs from sector to sector, as music does.
        disc.audio = (0..4_500 * SECTOR_BYTES)
            .map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8)
            .collect();
        disc
    }

    fn drive(disc: SimDisc, overread: Overread) -> Drive<SimDrive> {
        Drive::new(SimDrive::new(
            disc,
            Profile {
                overread,
                ..Profile::good()
            },
        ))
    }

    fn reads(lead_in: u32, lead_out: u32) -> Overread {
        Overread {
            lead_in,
            lead_out,
            repeats: false,
        }
    }

    #[test]
    fn a_drive_that_reads_outside_is_found_and_one_that_refuses_isn_t() {
        let detect = |overread| detect(&mut drive(disc(), overread), 0..4_500, 4_500).unwrap();
        assert_eq!(detect(reads(0, 0)), OverreadDetection::default());
        let both = OverreadDetection {
            lead_in: true,
            lead_out: true,
        };
        assert_eq!(detect(reads(SECTORS, SECTORS)), both);
        assert_eq!(
            detect(reads(SECTORS, 0)),
            OverreadDetection {
                lead_in: true,
                lead_out: false
            }
        );
        // Fewer sectors than the pipeline may need is no.
        assert_eq!(
            detect(reads(SECTORS, SECTORS - 1)),
            OverreadDetection {
                lead_in: true,
                lead_out: false
            }
        );
    }

    #[test]
    fn a_drive_that_repeats_the_program_area_doesn_t_overread() {
        let repeats = Overread {
            repeats: true,
            ..reads(SECTORS, SECTORS)
        };
        // Its audio gives it away.
        let found = detect(&mut drive(disc(), repeats), 0..4_500, 4_500).unwrap();
        assert_eq!(found, OverreadDetection::default());
        // On a disc that starts and ends in silence, its subchannel does.
        let mut quiet = disc();
        quiet.audio[..SECTORS as usize * SECTOR_BYTES].fill(0);
        let end = quiet.audio.len();
        quiet.audio[end - SECTORS as usize * SECTOR_BYTES..].fill(0);
        let found = detect(&mut drive(quiet.clone(), repeats), 0..4_500, 4_500).unwrap();
        assert_eq!(found, OverreadDetection::default());
        // A drive that really reads the silence there does overread.
        let found = detect(&mut drive(quiet, reads(SECTORS, SECTORS)), 0..4_500, 4_500).unwrap();
        assert!(found.lead_in && found.lead_out);
    }

    #[test]
    fn the_real_lead_in_and_lead_out_audio_counts() {
        let mut disc = disc();
        disc.lead_in_audio = (0..SECTORS as usize * SECTOR_BYTES)
            .map(|i| (i.wrapping_mul(40_503) >> 7) as u8)
            .collect();
        disc.lead_out_audio = (0..SECTORS as usize * SECTOR_BYTES)
            .map(|i| (i.wrapping_mul(97_861) >> 9) as u8)
            .collect();
        let found = detect(&mut drive(disc, reads(SECTORS, SECTORS)), 0..4_500, 4_500).unwrap();
        assert!(found.lead_in && found.lead_out);
    }

    #[test]
    fn a_side_the_disc_doesn_t_allow_isn_t_tried() {
        let mut drive = drive(disc(), reads(SECTORS, SECTORS));
        // A data track first, and a CD-Extra's data session after.
        let found = detect(&mut drive, 300..4_000, 4_500).unwrap();
        assert_eq!(found, OverreadDetection::default());
    }
}
