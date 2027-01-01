//! Sending an edit of a file's tags or cover without its audio (#1173), to a
//! Mirror that has the same audio already.
//!
//! - **What is sent** ([`Metadata`]) is how much there is before the audio,
//!   those bytes, and the bytes after it. Where the audio is, [`audio::probe`]
//!   says, as for the audio's hash; only a FLAC's or an MP3's is in one piece.
//! - **The other end** ([`around`]) puts them around the audio of the file it
//!   has, in a new file. Nothing here says that this is right: the caller goes
//!   by its SHA-256, and gets the whole file sent when it isn't.

use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::Path,
};

use discurator_protocol::{AudioFormat, jobs::METADATA_ONLY_PREFIX};

use crate::{
    audio::{self, Audio},
    files::{TempFile, copy_bytes},
};

/// Where the audio of `file` starts and ends, in a format that has it in one
/// piece; `None` for any other file.
fn audio_of(file: &mut File) -> io::Result<Option<(u64, u64)>> {
    Ok(match audio::probe(file)? {
        Some((AudioFormat::Flac | AudioFormat::Mp3, Audio::Ranges(ranges))) => match ranges[..] {
            [range] => Some(range),
            _ => None,
        },
        _ => None,
    })
}

/// What of a file isn't audio, as it is sent.
pub struct Metadata {
    file: File,
    /// How much of the file is before the audio, and where that ends.
    from: u64,
    to: u64,
    length: u64,
}

impl Metadata {
    /// That of the file at `path`; `None` if its audio isn't in one piece.
    pub fn of(path: &Path) -> io::Result<Option<Self>> {
        let mut file = File::open(path)?;
        let length = file.metadata()?.len();
        Ok(audio_of(&mut file)?.map(|(from, to)| Self {
            file,
            from,
            to,
            length,
        }))
    }

    /// How many bytes it is.
    pub fn size(&self) -> u64 {
        METADATA_ONLY_PREFIX as u64 + self.from + self.length.saturating_sub(self.to)
    }

    /// Read what there is from `offset` on into `buffer`: how much, 0 at the
    /// end.
    pub fn read_at(&mut self, offset: u64, buffer: &mut [u8]) -> io::Result<usize> {
        let prefix = self.from.to_be_bytes();
        let Some(at) = offset.checked_sub(METADATA_ONLY_PREFIX as u64) else {
            return (&prefix[offset as usize..]).read(buffer);
        };
        let (at, most) = if at < self.from {
            (at, self.from - at)
        } else {
            (self.to + (at - self.from), u64::MAX)
        };
        self.file.seek(SeekFrom::Start(at))?;
        self.file.by_ref().take(most).read(buffer)
    }
}

/// A new file for `target`, beside it: the metadata sent, which is at `sent`,
/// around the audio of the file that is at `target` now. `Err(why)` if they
/// can't be put together.
pub fn around(sent: &Path, target: &Path) -> io::Result<Result<TempFile, &'static str>> {
    let mut old = File::open(target)?;
    let Some((from, to)) = audio_of(&mut old)? else {
        return Ok(Err("its audio isn't in one piece"));
    };
    let mut sent = File::open(sent)?;
    let length = sent.metadata()?.len();
    let mut prefix = [0; METADATA_ONLY_PREFIX];
    if length < prefix.len() as u64 {
        return Ok(Err("what was sent is cut short"));
    }
    sent.read_exact(&mut prefix)?;
    let before = u64::from_be_bytes(prefix);
    if before > length - prefix.len() as u64 {
        return Ok(Err("what was sent is cut short"));
    }
    old.seek(SeekFrom::Start(from))?;
    let mut new = TempFile::for_target(target)?;
    copy_bytes(&mut sent.by_ref().take(before), &mut new.file)?;
    copy_bytes(&mut old.take(to - from), &mut new.file)?;
    copy_bytes(&mut sent, &mut new.file)?;
    Ok(Ok(new))
}

#[cfg(test)]
mod tests {
    use discurator_protocol::jobs::metadata_only_size;

    use super::*;
    use crate::files::{
        self,
        tests::{Scratch, flac},
    };

    fn id3(size: u8) -> Vec<u8> {
        let mut tag = b"ID3\x04\0\0\0\0\0".to_vec();
        tag.push(size);
        tag.extend(vec![b'x'; usize::from(size)]);
        tag
    }

    fn mp3(head: &[u8], tail: &[u8]) -> Vec<u8> {
        let mut bytes = head.to_vec();
        bytes.extend(b"\xff\xfb\x90\x00");
        bytes.extend([7; 900]);
        bytes.extend(tail);
        bytes
    }

    /// Everything `metadata` sends, `step` bytes at a time at most.
    fn all(metadata: &mut Metadata, step: usize) -> Vec<u8> {
        let mut sent = Vec::new();
        let mut buffer = vec![0; step];
        loop {
            match metadata.read_at(sent.len() as u64, &mut buffer).unwrap() {
                0 => return sent,
                read => sent.extend(&buffer[..read]),
            }
        }
    }

    #[test]
    fn metadata_goes_around_the_audio_that_is_there() {
        let scratch = Scratch::new("metadata-only");
        let audio = [b"\xff\xf8".to_vec(), vec![3; 5000]].concat();
        let mut id3v1 = b"TAG".to_vec();
        id3v1.resize(128, 0);
        let long = vec![b'c'; 3000];
        for (name, old, new) in [
            ("grow.flac", flac(&[], &audio), flac(&[(4, &long)], &audio)),
            (
                "shrink.flac",
                flac(&[(4, &long)], &audio),
                flac(&[], &audio),
            ),
            (
                "same.flac",
                flac(&[(4, b"abc")], &audio),
                flac(&[(4, b"xyz")], &audio),
            ),
            ("grow.mp3", mp3(b"", b""), mp3(&id3(90), &id3v1)),
            ("shrink.mp3", mp3(&id3(90), &id3v1), mp3(b"", b"")),
            ("tail.mp3", mp3(&id3(9), b""), mp3(&id3(9), &id3v1)),
        ] {
            let source = scratch.file(&format!("source/{name}"), &new);
            let target = scratch.file(&format!("mirror/{name}"), &old);
            let mut metadata = Metadata::of(&source).unwrap().unwrap();
            let sent = all(&mut metadata, 7);
            assert_eq!(sent, all(&mut metadata, 1 << 16), "{name}");
            assert_eq!(sent.len() as u64, metadata.size(), "{name}");
            let hashes = files::hash(&source).unwrap();
            assert_eq!(
                metadata_only_size(hashes.size, hashes.audio_bytes.unwrap()),
                Some(metadata.size()),
                "{name}"
            );
            let sent = scratch.file("mirror/sent", &sent);
            let mut made = around(&sent, &target).unwrap().ok().unwrap();
            assert_eq!(made.finish().unwrap(), hashes, "{name}");
            assert_eq!(std::fs::read(&target).unwrap(), old, "{name}");
        }
        assert_eq!(scratch.names("mirror").len(), 7, "nothing is left");
    }

    #[test]
    fn what_cant_be_put_together_isnt() {
        let scratch = Scratch::new("metadata-only-odd");
        let ogg = scratch.file("a.ogg", b"OggS and so on");
        assert!(Metadata::of(&ogg).unwrap().is_none());
        let good = scratch.file("a.flac", &flac(&[], b"\xff\xf8audio"));
        let sent = scratch.file("sent", b"\0\0\0\0\0\0\0\x05tag");
        assert!(around(&sent, &good).unwrap().is_err(), "less than it says");
        let short = scratch.file("short", b"\0\0");
        assert!(around(&short, &good).unwrap().is_err());
        let whole = scratch.file("whole", b"\0\0\0\0\0\0\0\x03tag");
        assert!(around(&whole, &ogg).unwrap().is_err());
        assert!(around(&whole, &good).unwrap().is_ok());
    }
}
