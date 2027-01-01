//! Detecting a drive's C2 error pointers (#813, ADR 0019).
//!
//! **Support.** The capabilities page (2Ah) says whether a drive returns C2
//! pointers, and so does the CD Read feature (1Eh); either is enough to try.
//! A drive that refuses READ CD with the C2 field (ILLEGAL REQUEST) has
//! none, whatever it says.
//!
//! **Layout.** MMC puts a sector's C2 pointers before its subchannel, but
//! many LG, ASUS and MediaTek drives return the subchannel first. One READ
//! CD asking for both, of sectors the disc reads cleanly, is split both ways:
//! the order whose Q frames pass their CRC is the drive's. A few sectors are
//! read, in case one's frame is bad.
//!
//! A drive without C2 returns zeros there, so zeros prove nothing: the
//! pointers are a hint, never a proof (ADR 0019). A drive whose C2 is false,
//! or a sector late (some Plextors), costs rereads, never accuracy, since
//! the rip pipeline never skips a pass for a clean read.

use crate::{
    Command, Drive, Error, Transport,
    mmc::{ReadCd, SubchannelOrder, SubchannelSelection},
    subcode::{crc_ok, q_from_raw},
};

/// Sectors read to tell the layout.
const SECTORS: u32 = 8;

/// What [`detect`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct C2Detection {
    /// The drive returns C2 pointers.
    pub supported: bool,
    /// Where it puts them when the subchannel comes too; `None` when it has
    /// none, or neither order's Q frames passed their CRC.
    pub layout: Option<SubchannelOrder>,
}

impl C2Detection {
    pub const NONE: C2Detection = C2Detection {
        supported: false,
        layout: None,
    };
}

impl std::fmt::Display for C2Detection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if !self.supported {
            return f.write_str("none");
        }
        f.write_str(match self.layout {
            Some(SubchannelOrder::C2First) => "yes, before the subchannel (as MMC has it)",
            Some(SubchannelOrder::SubchannelFirst) => "yes, after the subchannel",
            None => "yes, layout unknown",
        })
    }
}

/// Detect C2 support and its layout, reading from `lba`, a sector of audio
/// with [`SECTORS`] more after it. `claimed` is whether the capabilities
/// page or the CD Read feature says the drive has C2: without either, it
/// isn't tried.
pub fn detect<T: Transport>(
    drive: &mut Drive<T>,
    lba: i32,
    claimed: bool,
) -> Result<C2Detection, Error> {
    if !claimed {
        return Ok(C2Detection::NONE);
    }
    let read = ReadCd {
        c2: true,
        subchannel: SubchannelSelection::Raw,
        ..ReadCd::audio(lba, SECTORS)
    };
    let raw = match drive.send_raw(&read) {
        Ok(raw) => raw,
        Err(Error::Transport(error)) if error.is_illegal_request() => {
            return Ok(C2Detection::NONE);
        }
        Err(error) => return Err(error),
    };
    let good = |order: SubchannelOrder| {
        ReadCd { order, ..read }
            .parse(&raw)
            .ok()
            .and_then(|data| data.subchannel)
            .unwrap_or_default()
            .as_chunks::<96>()
            .0
            .iter()
            .filter(|frame| crc_ok(&q_from_raw(&frame[..])))
            .count()
    };
    let (first, after) = (
        good(SubchannelOrder::C2First),
        good(SubchannelOrder::SubchannelFirst),
    );
    let layout = match first.cmp(&after) {
        std::cmp::Ordering::Greater => Some(SubchannelOrder::C2First),
        std::cmp::Ordering::Less => Some(SubchannelOrder::SubchannelFirst),
        std::cmp::Ordering::Equal => None,
    };
    Ok(C2Detection {
        supported: true,
        layout,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::{C2, Profile, SimDisc, SimDrive};

    fn detect_with(profile: Profile) -> C2Detection {
        let disc = SimDisc::audio_disc(&[0], 10_000, SimDisc::noise(10_000, 9));
        let mut drive = Drive::new(SimDrive::new(disc, profile));
        let page = drive.capabilities().unwrap();
        detect(&mut drive, 1_000, page.c2_pointers).unwrap()
    }

    #[test]
    fn the_layout_whose_q_crc_holds_wins() {
        assert_eq!(
            detect_with(Profile::good()),
            C2Detection {
                supported: true,
                layout: Some(SubchannelOrder::C2First)
            }
        );
        assert_eq!(
            detect_with(Profile::swapped()).layout,
            Some(SubchannelOrder::SubchannelFirst)
        );
        // Late or false C2 is still C2, laid out as MMC has it.
        assert_eq!(
            detect_with(Profile::plextor_like()).layout,
            Some(SubchannelOrder::C2First)
        );
        let false_c2 = Profile {
            c2: C2::False { every: 3 },
            ..Profile::good()
        };
        assert!(detect_with(false_c2).supported);
    }

    #[test]
    fn a_drive_without_c2_has_none() {
        assert_eq!(
            detect_with(Profile {
                c2: C2::None,
                ..Profile::good()
            }),
            C2Detection::NONE
        );
        assert_eq!(C2Detection::NONE.to_string(), "none");
    }

    #[test]
    fn a_drive_that_refuses_read_cd_with_c2_has_none() {
        let profile = Profile {
            refuses: vec![(
                0xbe,
                crate::Sense {
                    key: crate::SenseKey::IllegalRequest,
                    asc: 0x24,
                    ascq: 0,
                },
            )],
            ..Profile::good()
        };
        assert_eq!(detect_with(profile), C2Detection::NONE);
    }

    #[test]
    fn bad_frames_everywhere_leave_the_layout_unknown() {
        let profile = Profile {
            bad_q_every: 1,
            ..Profile::good()
        };
        let detection = detect_with(profile);
        assert!(detection.supported);
        assert_eq!(detection.layout, None);
        assert_eq!(detection.to_string(), "yes, layout unknown");
    }
}
