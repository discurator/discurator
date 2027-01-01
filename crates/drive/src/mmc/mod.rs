//! The MMC commands the engine sends, each a builder of its CDB and a
//! parser of its answer ([`Command`]). Every one is allowed on a read-only
//! `/dev/srN` by Linux's command filter (see the crate's docs).
//!
//! Byte layouts are MMC-3's (draft revision 10g) and MMC-5's, and SPC-3's
//! for INQUIRY and MODE SENSE; each module names its tables. Multi-byte
//! fields are big-endian.

mod capabilities;
mod configuration;
mod inquiry;
mod read_cd;
mod sub_channel;
pub(crate) mod toc;

use std::time::Duration;

pub use capabilities::{CAPABILITIES_PAGE, CapabilitiesPage, ModeSenseCapabilities};
pub use configuration::{CD_READ_FEATURE, CdReadFeature, Configuration, GetConfiguration};
pub use inquiry::{Inquiry, InquiryData, TestUnitReady, UnitSerial};
pub use read_cd::{
    C2_BYTES, CdData, FlushCache, Q_BYTES, RAW_SUBCHANNEL_BYTES, ReadCd, SECTOR_BYTES, SectorType,
    SubchannelOrder, SubchannelSelection,
};
pub use sub_channel::{ReadSubChannel, SubChannelCode, SubChannelFormat};
pub use toc::{
    CD_TEXT_PACK_BYTES, CdTextPack, Control, FullToc, FullTocEntry, LEAD_OUT, ReadToc, SessionInfo,
    Toc, TocEntry, TocFormat, answer_length as toc_answer_length, cd_text_packs, msf_to_lba,
};

use crate::Error;

/// How long a command other than a read may take: long enough for a drive
/// to spin a disc up.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

/// How long a read may take: a drive can retry a scratch for a long time
/// before it gives up on a sector.
pub const READ_TIMEOUT: Duration = Duration::from_secs(120);

/// One MMC command: its CDB, how much it receives, and what its answer
/// means.
pub trait Command {
    /// What the answer means.
    type Output;

    /// The command's name, as MMC has it, for errors.
    const NAME: &'static str;

    /// The CDB to send.
    fn cdb(&self) -> Vec<u8>;

    /// The bytes it receives at most: the CDB's allocation length, or what
    /// its transfer length makes. 0 for a command that receives nothing.
    fn data_len(&self) -> usize;

    /// How long it may take.
    fn timeout(&self) -> Duration {
        DEFAULT_TIMEOUT
    }

    /// The answer, from the bytes the drive returned (`data_len` at most).
    fn parse(&self, data: &[u8]) -> Result<Self::Output, Error>;
}

/// An answer, with how long the drive took to give it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer<T> {
    pub value: T,
    pub took: Duration,
}

pub(crate) fn be16(data: &[u8], at: usize) -> Option<u16> {
    let bytes = data.get(at..at + 2)?;
    Some(u16::from_be_bytes([bytes[0], bytes[1]]))
}

pub(crate) fn be32(data: &[u8], at: usize) -> Option<u32> {
    let bytes = data.get(at..at + 4)?;
    Some(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

/// `data`, at least `needed` bytes of it, or the error that says it is
/// short.
pub(crate) fn at_least<'a>(
    command: &'static str,
    data: &'a [u8],
    needed: usize,
) -> Result<&'a [u8], Error> {
    if data.len() < needed {
        return Err(Error::Short {
            command,
            needed,
            got: data.len(),
        });
    }
    Ok(data)
}

/// Printable ASCII from an answer's text field, without the spaces and NULs
/// that pad it; anything else becomes `?`.
pub(crate) fn ascii(bytes: &[u8]) -> String {
    let text: String = bytes
        .iter()
        .map(|&byte| match byte {
            0x20..=0x7e => byte as char,
            0 => ' ',
            _ => '?',
        })
        .collect();
    text.trim().to_owned()
}
