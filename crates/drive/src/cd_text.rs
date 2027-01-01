//! CD-TEXT (#819, ADR 0019): the text a disc's lead-in may carry, which
//! READ TOC format 5 returns as raw packs ([`Drive::cd_text_packs`]).
//!
//! The pack layout is MMC-3's annex J and the Red Book's CD-TEXT, as the
//! drafts document them. Each pack is 18 bytes:
//!
//! - byte 0, the pack type: 80h title, 81h performer, 82h songwriter, 83h
//!   composer, 84h arranger, 85h message, 8Eh UPC/ISRC, 8Fh size
//!   information, and others;
//! - byte 1, the track the pack's first character belongs to (0 for the
//!   album), bit 7 an extension flag;
//! - byte 2, the sequence number;
//! - byte 3, the double-byte flag (bit 7), the block (bits 6-4, one per
//!   language) and the character position (bits 3-0);
//! - bytes 4-15, twelve bytes of text;
//! - bytes 16-17, a CRC-16 (polynomial 1021h, from 0) over bytes 0-15,
//!   stored inverted, as the Q channel's.
//!
//! A type's text is its packs' bytes one after another: each NUL ends one
//! track's string, from the first pack's track on. A string that is a tab
//! alone means "the same as the track before". The size information's
//! three packs say the block's character set (00h ISO 8859-1, 01h ASCII,
//! 80h MS-JIS) and language.
//!
//! [`parse`] reads block 0, the first language, in ISO 8859-1 or ASCII: the
//! album's and each track's title, performer, songwriter and composer.
//! Packs whose CRC fails are left out (a drive that returns every CRC as
//! zero is taken to have checked them itself). Other blocks, and a
//! double-byte or MS-JIS block, are reported in [`Parsed::ignored`] and
//! left out: other languages and MS-JIS are #822.
//!
//! [`Drive::cd_text_packs`]: crate::Drive::cd_text_packs

use std::collections::{BTreeMap, BTreeSet};

use crate::{mmc::CdTextPack, subcode::crc16};

/// A disc's CD-TEXT: the first block's, by album and track.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CdText {
    pub album: CdTextFields,
    pub tracks: BTreeMap<u8, CdTextFields>,
}

/// CD-TEXT's fields for the album or one track.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CdTextFields {
    pub title: Option<String>,
    pub performer: Option<String>,
    pub songwriter: Option<String>,
    pub composer: Option<String>,
}

/// The pack types read.
pub const TITLE: u8 = 0x80;
pub const PERFORMER: u8 = 0x81;
pub const SONGWRITER: u8 = 0x82;
pub const COMPOSER: u8 = 0x83;
/// The size information pack type.
pub const SIZE_INFO: u8 = 0x8f;

impl CdTextFields {
    /// The field a pack type holds.
    pub fn field(&self, pack_type: u8) -> Option<&str> {
        match pack_type {
            TITLE => self.title.as_deref(),
            PERFORMER => self.performer.as_deref(),
            SONGWRITER => self.songwriter.as_deref(),
            COMPOSER => self.composer.as_deref(),
            _ => None,
        }
    }

    fn field_mut(&mut self, pack_type: u8) -> Option<&mut Option<String>> {
        match pack_type {
            TITLE => Some(&mut self.title),
            PERFORMER => Some(&mut self.performer),
            SONGWRITER => Some(&mut self.songwriter),
            COMPOSER => Some(&mut self.composer),
            _ => None,
        }
    }

    /// It has no text at all.
    pub fn is_empty(&self) -> bool {
        [
            &self.title,
            &self.performer,
            &self.songwriter,
            &self.composer,
        ]
        .iter()
        .all(|field| field.is_none())
    }
}

impl CdText {
    pub fn is_empty(&self) -> bool {
        self.album.is_empty() && self.tracks.values().all(CdTextFields::is_empty)
    }
}

/// What [`parse`] made of the packs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Parsed {
    /// Block 0's text, if it has any it could read.
    pub text: Option<CdText>,
    /// Packs whose CRC failed.
    pub bad_crc: usize,
    /// What was left out, and why: other blocks, another character set.
    pub ignored: Vec<String>,
}

fn block(pack: &CdTextPack) -> u8 {
    (pack[3] >> 4) & 0x07
}

/// Read the CD-TEXT in `packs` (see the module's docs).
pub fn parse(packs: &[CdTextPack]) -> Parsed {
    let mut parsed = Parsed::default();
    let unchecked = !packs.is_empty() && packs.iter().all(|pack| pack[16] == 0 && pack[17] == 0);
    let good: Vec<&CdTextPack> = packs
        .iter()
        .filter(|pack| {
            let ok = unchecked || !crc16(&pack[..16]) == u16::from_be_bytes([pack[16], pack[17]]);
            if !ok {
                parsed.bad_crc += 1;
            }
            ok
        })
        .collect();
    let others: BTreeSet<u8> = good
        .iter()
        .map(|pack| block(pack))
        .filter(|&block| block != 0)
        .collect();
    for other in others {
        parsed
            .ignored
            .push(format!("block {other} (another language)"));
    }
    let first: Vec<&CdTextPack> = good.into_iter().filter(|pack| block(pack) == 0).collect();
    // The character set, from the size information's first pack.
    let charset = first
        .iter()
        .filter(|pack| pack[0] == SIZE_INFO)
        .min_by_key(|pack| pack[1])
        .map(|pack| pack[4]);
    match charset {
        None | Some(0x00) | Some(0x01) => {}
        Some(code) => {
            parsed.ignored.push(format!(
                "block 0 in character set {code:#04x}{}",
                if code == 0x80 { " (MS-JIS)" } else { "" }
            ));
            return parsed;
        }
    }
    if first.iter().any(|pack| pack[3] & 0x80 != 0) {
        parsed
            .ignored
            .push("block 0 in double-byte characters".to_owned());
        return parsed;
    }
    let mut text = CdText::default();
    for pack_type in [TITLE, PERFORMER, SONGWRITER, COMPOSER] {
        let mut packs: Vec<&CdTextPack> = first
            .iter()
            .copied()
            .filter(|pack| pack[0] == pack_type)
            .collect();
        if packs.is_empty() {
            continue;
        }
        packs.sort_by_key(|pack| pack[2]);
        let mut track = packs[0][1] & 0x7f;
        let mut bytes: Vec<u8> = Vec::new();
        let mut previous: Option<String> = None;
        let mut strings: Vec<(u8, String)> = Vec::new();
        for pack in packs {
            for &byte in &pack[4..16] {
                if byte == 0 {
                    strings.push((track, latin1(&bytes)));
                    bytes.clear();
                    track = track.saturating_add(1);
                } else {
                    bytes.push(byte);
                }
            }
        }
        if !bytes.is_empty() {
            strings.push((track, latin1(&bytes)));
        }
        for (track, value) in strings {
            let value = if value == "\t" {
                match &previous {
                    Some(previous) => previous.clone(),
                    None => continue,
                }
            } else {
                value
            };
            previous = Some(value.clone());
            let value = value.trim().to_owned();
            if value.is_empty() {
                continue;
            }
            let fields = if track == 0 {
                &mut text.album
            } else {
                text.tracks.entry(track).or_default()
            };
            if let Some(field) = fields.field_mut(pack_type) {
                *field = Some(value);
            }
        }
    }
    text.tracks.retain(|_, fields| !fields.is_empty());
    parsed.text = (!text.is_empty()).then_some(text);
    parsed
}

/// ISO 8859-1 (ASCII's superset) as text, control characters but the tab
/// left out.
fn latin1(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|&byte| char::from(byte))
        .filter(|c| *c == '\t' || !c.is_control())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::SimDisc;

    fn fields(title: &str, performer: Option<&str>) -> CdTextFields {
        CdTextFields {
            title: Some(title.to_owned()),
            performer: performer.map(str::to_owned),
            ..CdTextFields::default()
        }
    }

    fn packs_of(text: CdText) -> Vec<CdTextPack> {
        let mut disc = SimDisc::audio_disc(&[0, 100, 200], 300, Vec::new());
        disc.cd_text = Some(text);
        disc.cd_text_packs()
    }

    fn reseal(pack: &mut CdTextPack) {
        let crc = !crc16(&pack[..16]);
        pack[16..18].copy_from_slice(&crc.to_be_bytes());
    }

    #[test]
    fn the_simulated_drive_s_packs_read_back() {
        let text = CdText {
            album: CdTextFields {
                songwriter: Some("Somebody Else".to_owned()),
                ..fields("A Made-up Album", Some("Nobody"))
            },
            tracks: [
                (1, fields("One", Some("Nobody"))),
                (2, fields("A Second Title, Rather Longer Than A Pack", None)),
                (3, fields("Trois été", None)),
            ]
            .into(),
        };
        let parsed = parse(&packs_of(text.clone()));
        assert_eq!(parsed.text, Some(text));
        assert_eq!(parsed.bad_crc, 0);
        assert!(parsed.ignored.is_empty());
    }

    #[test]
    fn a_tab_repeats_the_track_before_and_a_bad_crc_is_left_out() {
        let mut packs = packs_of(CdText {
            album: fields("Album", None),
            tracks: [(1, fields("Same", None)), (2, fields("\t", None))].into(),
        });
        let text = parse(&packs).text.unwrap();
        assert_eq!(text.tracks[&2].title.as_deref(), Some("Same"));
        packs[0][5] ^= 1;
        assert_eq!(parse(&packs).bad_crc, 1);
    }

    #[test]
    fn other_blocks_and_character_sets_are_ignored() {
        let mut packs = packs_of(CdText {
            album: fields("Album", None),
            tracks: BTreeMap::new(),
        });
        // A copy of the title pack in block 1.
        let mut other = packs[0];
        other[3] |= 0x10;
        reseal(&mut other);
        packs.push(other);
        let parsed = parse(&packs);
        assert_eq!(parsed.text.unwrap().album.title.as_deref(), Some("Album"));
        assert_eq!(parsed.ignored, ["block 1 (another language)"]);
        // Block 0 in MS-JIS.
        let size = packs.iter_mut().find(|pack| pack[0] == SIZE_INFO).unwrap();
        size[4] = 0x80;
        reseal(size);
        let parsed = parse(&packs);
        assert_eq!(parsed.text, None);
        assert!(
            parsed.ignored.iter().any(|why| why.contains("MS-JIS")),
            "{:?}",
            parsed.ignored
        );
    }

    #[test]
    fn zero_crcs_are_a_drive_that_checked_them() {
        let mut packs = packs_of(CdText {
            album: fields("Album", Some("Band")),
            tracks: BTreeMap::new(),
        });
        for pack in &mut packs {
            pack[16] = 0;
            pack[17] = 0;
        }
        let parsed = parse(&packs);
        assert_eq!(
            parsed.text.unwrap().album.performer.as_deref(),
            Some("Band")
        );
        assert_eq!(parse(&[]), Parsed::default());
    }
}
