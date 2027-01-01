//! GET CONFIGURATION (46h) of the CD Read feature (001Eh): MMC-5 6.6 for the
//! command and its header, 5.3.15 for the feature.

use super::{Command, at_least, be16, be32};
use crate::Error;

/// The CD Read feature: reading CDs with READ CD, its C2 and CD-TEXT.
pub const CD_READ_FEATURE: u16 = 0x001e;

/// GET CONFIGURATION, asking for the CD Read feature alone.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GetConfiguration;

/// What GET CONFIGURATION says.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Configuration {
    /// The profile the drive is in for the disc in it: 0008h for a CD-ROM,
    /// 0 for none.
    pub current_profile: u16,
    /// The CD Read feature, if the drive has it.
    pub cd_read: Option<CdReadFeature>,
}

/// The CD Read feature's descriptor.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CdReadFeature {
    /// It is current: the disc in the drive can be read so.
    pub current: bool,
    pub version: u8,
    /// Byte 4 bit 0: it reads CD-TEXT (READ TOC format 5).
    pub cd_text: bool,
    /// Byte 4 bit 1: it returns C2 error pointers.
    pub c2: bool,
    /// Byte 4 bit 7: it can play audio digitally (DAP).
    pub dap: bool,
}

impl Command for GetConfiguration {
    type Output = Configuration;
    const NAME: &'static str = "GET CONFIGURATION";

    fn cdb(&self) -> Vec<u8> {
        // MMC-5 table 274: opcode, RT (10b: this feature alone), starting
        // feature number (2), reserved (3), allocation length (2), control.
        let [feature_high, feature_low] = CD_READ_FEATURE.to_be_bytes();
        let [high, low] = (self.data_len() as u16).to_be_bytes();
        vec![0x46, 0x02, feature_high, feature_low, 0, 0, 0, high, low, 0]
    }

    fn data_len(&self) -> usize {
        64
    }

    fn parse(&self, data: &[u8]) -> Result<Configuration, Error> {
        // MMC-5 table 275: data length (4, the bytes after it), reserved
        // (2), current profile (2), then the feature descriptors: feature
        // code (2), version, persistent and current (byte 2), additional
        // length (byte 3), and the feature's own bytes.
        let data = at_least(Self::NAME, data, 8)?;
        let length = be32(data, 0).expect("8 bytes") as usize;
        let end = (4 + length).min(data.len());
        let current_profile = be16(data, 6).expect("8 bytes");
        let mut at = 8;
        let mut cd_read = None;
        while at + 4 <= end {
            let code = be16(data, at).expect("within");
            let flags = data[at + 2];
            let extra = usize::from(data[at + 3]);
            if code == CD_READ_FEATURE {
                let own = |offset: usize| {
                    (offset < extra)
                        .then(|| data.get(at + 4 + offset).copied())
                        .flatten()
                        .unwrap_or(0)
                };
                cd_read = Some(CdReadFeature {
                    current: flags & 0x01 != 0,
                    version: (flags >> 2) & 0x0f,
                    cd_text: own(0) & 0x01 != 0,
                    c2: own(0) & 0x02 != 0,
                    dap: own(0) & 0x80 != 0,
                });
                break;
            }
            at += 4 + extra;
        }
        Ok(Configuration {
            current_profile,
            cd_read,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(profile: u16, features: &[(u16, u8, &[u8])]) -> Vec<u8> {
        let mut body = vec![0, 0];
        body.extend_from_slice(&profile.to_be_bytes());
        for &(code, flags, own) in features {
            body.extend_from_slice(&code.to_be_bytes());
            body.push(flags);
            body.push(own.len() as u8);
            body.extend_from_slice(own);
        }
        let mut answer = (body.len() as u32).to_be_bytes().to_vec();
        answer.extend(body);
        answer
    }

    #[test]
    fn the_cd_read_feature_is_read() {
        // Version 2, persistent and current; CD-TEXT and C2, no DAP.
        let data = answer(0x0008, &[(0x001e, 0x0b, &[0x03, 0, 0, 0])]);
        assert_eq!(
            GetConfiguration.parse(&data).unwrap(),
            Configuration {
                current_profile: 8,
                cd_read: Some(CdReadFeature {
                    current: true,
                    version: 2,
                    cd_text: true,
                    c2: true,
                    dap: false,
                }),
            }
        );
        assert_eq!(
            GetConfiguration.cdb(),
            [0x46, 0x02, 0x00, 0x1e, 0, 0, 0, 0, 64, 0]
        );
    }

    #[test]
    fn other_features_are_skipped_and_a_missing_one_is_none() {
        let data = answer(
            0x0008,
            &[(0x001d, 0x01, &[0; 4]), (0x001e, 0x00, &[0x80, 0, 0, 0])],
        );
        let feature = GetConfiguration.parse(&data).unwrap().cd_read.unwrap();
        assert!(feature.dap && !feature.c2 && !feature.cd_text && !feature.current);
        let none = answer(0, &[(0x001d, 0x01, &[0; 4])]);
        assert_eq!(GetConfiguration.parse(&none).unwrap().cd_read, None);
        // A version 0 descriptor with none of its own bytes says neither.
        let bare = answer(0x0008, &[(0x001e, 0x01, &[])]);
        let feature = GetConfiguration.parse(&bare).unwrap().cd_read.unwrap();
        assert!(feature.current && !feature.c2 && !feature.cd_text);
    }
}
