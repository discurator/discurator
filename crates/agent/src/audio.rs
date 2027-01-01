//! What audio a file holds, and where its encoded audio is (#500).
//!
//! [`probe`] finds a file's [`AudioFormat`] by its content, not its name,
//! and the byte ranges of its encoded audio: everything a tag writer has no
//! business touching. Their SHA-256 is the file's `audio_sha256`, so
//! rewriting tags or pictures must leave it as it was (`files::hash_open`).
//!
//! - **FLAC**: every byte after the metadata blocks (and an ID3v2 tag in
//!   front of `fLaC`, which some taggers add).
//! - **MP3**: the MPEG frames, between an ID3v2 tag at the start and an APE
//!   tag, a Lyrics3 tag and an ID3v1 tag at the end. It must start with a
//!   layer III frame header.
//! - **MP4** (`.m4a`, AAC or ALAC): the payload of every top-level `mdat`
//!   box, in order. The tags are in `moov`, which a writer may grow or
//!   move; the samples stay as they are, wherever their box goes.
//! - **Ogg Vorbis and Opus**: the bytes of every packet of the first
//!   logical stream after its header packets (three for Vorbis, two for
//!   Opus, the second of each being its comments). Pages are framing that a
//!   tag writer renumbers when the comments grow, so they don't count.
//!
//! Anything else, or a file whose container doesn't parse, has no audio
//! range: its hash is of the whole file. Other audio formats (APE,
//! WavPack, WMA, DSF, WAV…) are kept as they are (ADR 0010).

use std::io::{self, Read, Seek, SeekFrom};

use discurator_protocol::AudioFormat;

/// Where a file's encoded audio is: byte ranges, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Audio {
    /// From `from` to the end of each range, in the file.
    Ranges(Vec<(u64, u64)>),
    /// An Ogg stream: its audio packets, which [`OggPackets`] picks out
    /// while the file is read.
    Ogg { serial: u32, headers: usize },
}

/// A file's format and where its audio is, when it is one of those the
/// Agent handles; `None` otherwise.
pub fn probe(file: &mut (impl Read + Seek)) -> io::Result<Option<(AudioFormat, Audio)>> {
    let length = file.seek(SeekFrom::End(0))?;
    file.seek(SeekFrom::Start(0))?;
    let mut head = [0u8; 12];
    let read = read_fully(file, &mut head)?;
    let head = &head[..read];
    let id3 = id3v2_size(head);
    let found = if head.starts_with(b"OggS") {
        ogg(file)?
    } else if head.len() >= 8 && &head[4..8] == b"ftyp" {
        mp4(file, length)?.map(|ranges| (AudioFormat::Mp4, Audio::Ranges(ranges)))
    } else {
        file.seek(SeekFrom::Start(id3))?;
        let mut marker = [0u8; 4];
        if read_fully(file, &mut marker)? < 4 {
            None
        } else if &marker == b"fLaC" {
            flac_audio(file, id3 + 4, length)?
                .map(|from| (AudioFormat::Flac, Audio::Ranges(vec![(from, length)])))
        } else if is_layer_three(marker) {
            let end = mp3_end(file, length)?;
            (end > id3).then(|| (AudioFormat::Mp3, Audio::Ranges(vec![(id3, end)])))
        } else {
            None
        }
    };
    file.seek(SeekFrom::Start(0))?;
    Ok(found)
}

/// The size of an ID3v2 tag at the start, header and footer included; 0
/// without one.
fn id3v2_size(head: &[u8]) -> u64 {
    if head.len() < 10 || &head[..3] != b"ID3" {
        return 0;
    }
    let size = head[6..10]
        .iter()
        .fold(0u64, |size, byte| size << 7 | u64::from(byte & 0x7f));
    let footer = if head[5] & 0x10 != 0 { 10 } else { 0 };
    10 + size + footer
}

/// Where a FLAC file's frames start, its metadata blocks starting at
/// `from`; `None` if they run past its end.
fn flac_audio(file: &mut (impl Read + Seek), mut at: u64, length: u64) -> io::Result<Option<u64>> {
    file.seek(SeekFrom::Start(at))?;
    loop {
        let mut block = [0u8; 4];
        if read_fully(file, &mut block)? < 4 {
            return Ok(None);
        }
        let last = block[0] & 0x80 != 0;
        let size = u64::from(u32::from_be_bytes([0, block[1], block[2], block[3]]));
        at += 4 + size;
        if at > length {
            return Ok(None);
        }
        if last {
            return Ok(Some(at));
        }
        file.seek(SeekFrom::Start(at))?;
    }
}

/// Whether four bytes start an MPEG audio layer III frame: the sync, a
/// version that exists, layer III, a bitrate and a sample rate that do.
fn is_layer_three(header: [u8; 4]) -> bool {
    header[0] == 0xff
        && header[1] & 0xe0 == 0xe0
        && (header[1] >> 3) & 0b11 != 0b01
        && (header[1] >> 1) & 0b11 == 0b01
        && header[2] >> 4 != 0b1111
        && (header[2] >> 2) & 0b11 != 0b11
}

/// Where an MP3's frames end: before an ID3v1 tag, a Lyrics3 v2 tag and an
/// APE tag at the end, whichever it has.
fn mp3_end(file: &mut (impl Read + Seek), length: u64) -> io::Result<u64> {
    let mut end = length;
    fn tail(file: &mut (impl Read + Seek), from: u64, size: usize) -> io::Result<Vec<u8>> {
        let mut bytes = vec![0; size];
        file.seek(SeekFrom::Start(from))?;
        let read = read_fully(file, &mut bytes)?;
        bytes.truncate(read);
        Ok(bytes)
    }
    if end >= 128 && tail(file, end - 128, 3)? == b"TAG" {
        end -= 128;
    }
    // Lyrics3 v2: "<size: 6 digits>LYRICS200" before the ID3v1 tag.
    if end >= 15 {
        let marker = tail(file, end - 15, 15)?;
        if &marker[6..] == b"LYRICS200"
            && let Some(size) = std::str::from_utf8(&marker[..6])
                .ok()
                .and_then(|digits| digits.parse::<u64>().ok())
            && size + 15 <= end
        {
            end -= size + 15;
        }
    }
    // An APE tag ends with a 32-byte footer, "APETAGEX", its size (which
    // counts the footer but not a header), and flags saying it has one.
    if end >= 32 {
        let footer = tail(file, end - 32, 32)?;
        if &footer[..8] == b"APETAGEX" {
            let size = u64::from(u32::from_le_bytes(footer[12..16].try_into().unwrap()));
            let flags = u32::from_le_bytes(footer[20..24].try_into().unwrap());
            let header = if flags & (1 << 31) != 0 { 32 } else { 0 };
            if size + header <= end {
                end -= size + header;
            }
        }
    }
    Ok(end)
}

/// An MP4 file's `mdat` payloads; `None` if its boxes don't parse or it
/// has no `mdat`.
fn mp4(file: &mut (impl Read + Seek), length: u64) -> io::Result<Option<Vec<(u64, u64)>>> {
    let mut at = 0u64;
    let mut ranges = Vec::new();
    while at < length {
        file.seek(SeekFrom::Start(at))?;
        let mut header = [0u8; 8];
        if read_fully(file, &mut header)? < 8 {
            return Ok(None);
        }
        let mut size = u64::from(u32::from_be_bytes(header[..4].try_into().unwrap()));
        let mut payload = at + 8;
        if size == 1 {
            let mut large = [0u8; 8];
            if read_fully(file, &mut large)? < 8 {
                return Ok(None);
            }
            size = u64::from_be_bytes(large);
            payload += 8;
        } else if size == 0 {
            size = length - at;
        }
        if size < payload - at || at + size > length {
            return Ok(None);
        }
        if &header[4..8] == b"mdat" {
            ranges.push((payload, at + size));
        }
        at += size;
    }
    Ok((!ranges.is_empty()).then_some(ranges))
}

/// An Ogg file whose first stream is Vorbis or Opus.
fn ogg(file: &mut (impl Read + Seek)) -> io::Result<Option<(AudioFormat, Audio)>> {
    file.seek(SeekFrom::Start(0))?;
    let mut header = [0u8; 27];
    if read_fully(file, &mut header)? < 27 {
        return Ok(None);
    }
    let serial = u32::from_le_bytes(header[14..18].try_into().unwrap());
    let segments = usize::from(header[26]);
    let mut table = vec![0u8; segments];
    if read_fully(file, &mut table)? < segments {
        return Ok(None);
    }
    let mut first = [0u8; 8];
    let read = read_fully(file, &mut first)?;
    let first = &first[..read];
    Ok(if first.starts_with(b"\x01vorbis") {
        Some((AudioFormat::OggVorbis, Audio::Ogg { serial, headers: 3 }))
    } else if first.starts_with(b"OpusHead") {
        Some((AudioFormat::Opus, Audio::Ogg { serial, headers: 2 }))
    } else {
        None
    })
}

/// Picks an Ogg stream's audio packets out of its pages as the file goes
/// by, feeding their bytes to `hash`. A page that doesn't parse ends it:
/// [`OggPackets::finish`] then says the stream wasn't whole.
pub struct OggPackets {
    serial: u32,
    /// Header packets still to pass.
    headers: usize,
    /// The bytes of the page being read.
    page: Vec<u8>,
    broken: bool,
}

impl OggPackets {
    pub fn new(serial: u32, headers: usize) -> Self {
        Self {
            serial,
            headers,
            page: Vec::new(),
            broken: false,
        }
    }

    /// Take the next bytes of the file, handing audio packet bytes to
    /// `hash`.
    pub fn update(&mut self, mut chunk: &[u8], hash: &mut impl FnMut(&[u8])) {
        while !chunk.is_empty() && !self.broken {
            let need = self.needed();
            let take = need.saturating_sub(self.page.len()).min(chunk.len()).max(1);
            self.page.extend_from_slice(&chunk[..take]);
            chunk = &chunk[take..];
            if self.page.len() >= self.needed() {
                self.page_done(hash);
            }
        }
    }

    /// How many bytes the page being read has, as far as its header says.
    fn needed(&self) -> usize {
        if self.page.len() < 27 {
            return 27;
        }
        let segments = usize::from(self.page[26]);
        if self.page.len() < 27 + segments {
            return 27 + segments;
        }
        27 + segments
            + self.page[27..27 + segments]
                .iter()
                .map(|&s| usize::from(s))
                .sum::<usize>()
    }

    fn page_done(&mut self, hash: &mut impl FnMut(&[u8])) {
        let page = std::mem::take(&mut self.page);
        if &page[..4] != b"OggS" {
            self.broken = true;
            return;
        }
        let serial = u32::from_le_bytes(page[14..18].try_into().unwrap());
        if serial != self.serial {
            return;
        }
        let segments = usize::from(page[26]);
        let mut at = 27 + segments;
        for &lacing in &page[27..27 + segments] {
            let lacing = usize::from(lacing);
            if self.headers == 0 {
                hash(&page[at..at + lacing]);
            }
            at += lacing;
            // A segment shorter than 255 ends its packet.
            if lacing < 255 && self.headers > 0 {
                self.headers -= 1;
            }
        }
    }

    /// Whether the stream parsed to its end, every header passed.
    pub fn finish(self) -> bool {
        !self.broken && self.page.is_empty() && self.headers == 0
    }
}

/// Fill as much of `buffer` as the reader has; how much that was.
pub fn read_fully(reader: &mut (impl Read + ?Sized), buffer: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buffer.len() {
        match reader.read(&mut buffer[filled..]) {
            Ok(0) => break,
            Ok(read) => filled += read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(filled)
}
