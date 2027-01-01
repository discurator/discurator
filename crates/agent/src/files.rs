//! The file work under the [`executor`](crate::executor): hashing,
//! temporary files, and renames that never replace what is there.
//!
//! - **Hashes.** A file's [`FileHashes`] are its size, the SHA-256 of the
//!   whole file, and for a FLAC file the SHA-256 of its audio frames: every
//!   byte after the metadata blocks (and an ID3v2 tag before them, which
//!   some taggers add). Tags and pictures are metadata blocks, so writing
//!   them must leave the audio hash as it was. Hashing the frames rather
//!   than decoding them needs no decoder, and is stricter: a tag writer has
//!   no business touching a single byte of them. FLAC's own STREAMINFO MD5
//!   isn't used, because it sits in the metadata, where a broken writer
//!   would leave it intact while mangling the audio.
//! - **Temporary files** are written in the folder of the file they become,
//!   under a short random name, [`TEMP_PREFIX`]`<10 random>`[`TEMP_SUFFIX`]
//!   (19 bytes): a name can already be the 255 bytes a filesystem allows,
//!   so `<name>.partial` could be too long. They are synced, then renamed
//!   into place, so a file is never seen half written. One left behind by a
//!   crash is only ever a `.dsc-*.tmp`, which scans should skip. A copy for
//!   a Mirror ([`TempFile::copied_for`]) always has the same one for the same
//!   file, so whole albums left behind by a crash never pile up: the next
//!   try starts it again.
//! - **Renames** to a path that must be free use the kernel's no-replace
//!   rename (`renameat2(RENAME_NOREPLACE)` on Linux, `renamex_np(RENAME_EXCL)`
//!   on macOS), so a file that appears there in the meantime is never
//!   overwritten. Filesystems without it (some FUSE ones) get a check and a
//!   plain rename.

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

use discurator_protocol::{AudioFormat, FileHashes, Sha256};

use crate::audio::{self, Audio};
use sha2::Digest;

/// What every temporary file's name starts with.
pub const TEMP_PREFIX: &str = ".dsc-";
/// What every temporary file's name ends with.
pub const TEMP_SUFFIX: &str = ".tmp";

/// How much is read at a time when hashing and copying.
const CHUNK: usize = 1 << 20;

/// `path`'s hashes, in one pass over it.
pub fn hash(path: &Path) -> io::Result<FileHashes> {
    let mut file = File::open(path)?;
    hash_open(&mut file)
}

/// The hashes of an open file, read from the start: its audio's too, and
/// its format, when it is one the Agent handles ([`audio::probe`]).
pub fn hash_open(file: &mut File) -> io::Result<FileHashes> {
    hash_open_with(file, |_| {})
}

/// [`hash_open`], handing every chunk of the file to `each` as it is read,
/// in order, for a caller that wants its bytes as well (a Scan's text).
pub fn hash_open_with(file: &mut File, mut each: impl FnMut(&[u8])) -> io::Result<FileHashes> {
    #[cfg(any(test, feature = "faults"))]
    crate::faults::strike(file)?;
    let probed = audio::probe(file)?;
    file.seek(SeekFrom::Start(0))?;
    let mut whole = sha2::Sha256::new();
    let mut audio_hash = probed.as_ref().map(|_| sha2::Sha256::new());
    let mut ogg = match &probed {
        Some((_, Audio::Ogg { serial, headers })) => {
            Some(audio::OggPackets::new(*serial, *headers))
        }
        _ => None,
    };
    let ranges: &[(u64, u64)] = match &probed {
        Some((_, Audio::Ranges(ranges))) => ranges,
        _ => &[],
    };
    let mut buffer = vec![0; CHUNK];
    let mut at = 0u64;
    loop {
        let read = match file.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        let chunk = &buffer[..read];
        whole.update(chunk);
        each(chunk);
        if let Some(hash) = &mut audio_hash {
            match &mut ogg {
                Some(ogg) => ogg.update(chunk, &mut |bytes| hash.update(bytes)),
                None => {
                    let end = at + read as u64;
                    for &(from, to) in ranges {
                        let (from, to) = (from.max(at), to.min(end));
                        if from < to {
                            hash.update(&chunk[(from - at) as usize..(to - at) as usize]);
                        }
                    }
                }
            }
        }
        at += read as u64;
    }
    // An Ogg stream that didn't parse to its end has no audio hash.
    let whole_stream = ogg.is_none_or(audio::OggPackets::finish);
    let audio_bytes = match (&probed, ranges) {
        (Some((AudioFormat::Flac | AudioFormat::Mp3, _)), [(from, to)]) => Some(to - from),
        _ => None,
    };
    let (format, audio_sha256) = match (&probed, audio_hash) {
        (Some((format, _)), Some(hash)) if whole_stream => (Some(*format), Some(digest(hash))),
        _ => (None, None),
    };
    Ok(FileHashes {
        size: at,
        sha256: digest(whole),
        audio_sha256,
        format,
        audio_bytes,
    })
}

fn digest(hasher: sha2::Sha256) -> Sha256 {
    Sha256(hasher.finalize().into())
}

/// Where a FLAC file's audio frames start: after an ID3v2 tag if it has
/// one, `fLaC`, and every metadata block. `None` if it isn't FLAC, or its
/// metadata runs past its end.
pub fn flac_audio_offset(file: &mut (impl Read + Seek)) -> io::Result<Option<u64>> {
    Ok(match audio::probe(file)? {
        Some((AudioFormat::Flac, Audio::Ranges(ranges))) => ranges.first().map(|&(from, _)| from),
        _ => None,
    })
}

/// Copy the rest of `from` to `to`, read and written here: `io::copy` asks
/// the kernel to (`copy_file_range`), and Btrfs and XFS answer by sharing the
/// blocks.
pub fn copy_bytes(from: &mut impl Read, to: &mut File) -> io::Result<()> {
    let mut buffer = vec![0; CHUNK];
    loop {
        match from.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(read) => to.write_all(&buffer[..read])?,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

/// A temporary file beside the file it becomes, removed when dropped unless
/// it was renamed into place.
pub struct TempFile {
    path: PathBuf,
    pub file: File,
    placed: bool,
}

impl TempFile {
    /// A new, empty one in `folder`.
    pub fn create_in(folder: &Path) -> io::Result<Self> {
        loop {
            let path = folder.join(temp_name());
            match OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(file) => {
                    return Ok(Self {
                        path,
                        file,
                        placed: false,
                    });
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
    }

    /// A copy of `source`, in `folder`, open to read and write from the
    /// start.
    pub fn copy_of(source: &Path, folder: &Path) -> io::Result<Self> {
        let mut temp = Self::create_in(folder)?;
        let mut from = File::open(source)?;
        io::copy(&mut from, &mut temp.file)?;
        temp.file.seek(SeekFrom::Start(0))?;
        Ok(temp)
    }

    /// A copy of `source` that becomes `target`, beside it, with data of its
    /// own ([`copy_bytes`]).
    pub fn copied_for(source: &Path, target: &Path) -> io::Result<Self> {
        let mut from = File::open(source)?;
        let mut temp = Self::for_target(target)?;
        copy_bytes(&mut from, &mut temp.file)?;
        Ok(temp)
    }

    /// An empty one that becomes `target`, beside it, always with the same
    /// name: one an earlier try left behind is started again.
    pub fn for_target(target: &Path) -> io::Result<Self> {
        let folder = target
            .parent()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "a path with no folder"))?;
        let name = target.file_name().unwrap_or_default();
        let digest = sha2::Sha256::digest(name.as_encoded_bytes());
        let path = folder.join(temp_name_of(digest.first_chunk().expect("32 bytes")));
        match fs::remove_file(&path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)?;
        Ok(Self {
            path,
            file,
            placed: false,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Flush it to the disk and hash what is there, read back.
    pub fn finish(&mut self) -> io::Result<FileHashes> {
        self.file.flush()?;
        self.file.sync_all()?;
        hash_open(&mut self.file)
    }

    /// Rename it to `to`, which must be free.
    pub fn place_new(mut self, to: &Path) -> io::Result<()> {
        rename_new(&self.path, to)?;
        self.placed = true;
        sync_folder(to);
        Ok(())
    }

    /// Rename it over `to`, replacing what is there.
    pub fn place_over(mut self, to: &Path) -> io::Result<()> {
        fs::rename(&self.path, to)?;
        self.placed = true;
        sync_folder(to);
        Ok(())
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        if !self.placed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// `.dsc-<10 random lowercase letters and digits>.tmp`.
fn temp_name() -> String {
    let mut random = [0u8; 10];
    getrandom::fill(&mut random).expect("the OS has random numbers");
    temp_name_of(&random)
}

/// `.dsc-<10 lowercase letters and digits>.tmp`, from these bytes.
fn temp_name_of(bytes: &[u8; 10]) -> String {
    const ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
    let name: String = bytes
        .iter()
        .map(|byte| ALPHABET[usize::from(byte & 31)] as char)
        .collect();
    format!("{TEMP_PREFIX}{name}{TEMP_SUFFIX}")
}

/// Make the rename of the file at `path` durable, as far as the platform
/// allows: sync its folder.
pub fn sync_folder(path: &Path) {
    if let Some(folder) = path.parent()
        && let Ok(folder) = File::open(folder)
    {
        let _ = folder.sync_all();
    }
}

/// Rename `from` to `to` if nothing is at `to`; `AlreadyExists` if
/// something is.
pub fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    match rename_exclusive(from, to) {
        Err(error) if unsupported(&error) => {
            // Without the kernel's help: there is a moment in which
            // something could appear at `to` and be replaced.
            if fs::symlink_metadata(to).is_ok() {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("{} is already there", to.display()),
                ));
            }
            fs::rename(from, to)
        }
        result => result,
    }
}

/// Whether a no-replace rename failed because the filesystem can't do one.
fn unsupported(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error(),
        Some(libc::EINVAL | libc::ENOSYS | libc::ENOTSUP)
    )
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn rename_exclusive(from: &Path, to: &Path) -> io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};

    let c = |path: &Path| {
        CString::new(path.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "a path with a NUL in it"))
    };
    let (from, to) = (c(from)?, c(to)?);
    // SAFETY: both are valid NUL-terminated strings for the whole call.
    #[cfg(target_os = "linux")]
    let result = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    // SAFETY: as above.
    #[cfg(target_os = "macos")]
    let result = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn rename_exclusive(_from: &Path, _to: &Path) -> io::Result<()> {
    Err(io::Error::from_raw_os_error(libc::ENOSYS))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A fresh directory for one test, removed when it ends.
    pub struct Scratch(pub PathBuf);

    impl Scratch {
        pub fn new(name: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("discurator-agent-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            // macOS's temp dir is behind a symlink (/var → /private/var).
            Self(fs::canonicalize(&dir).unwrap())
        }

        pub fn file(&self, relative: &str, content: &[u8]) -> PathBuf {
            let path = self.0.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, content).unwrap();
            path
        }

        /// The names in `relative`, sorted.
        pub fn names(&self, relative: &str) -> Vec<String> {
            let mut names: Vec<String> = fs::read_dir(self.0.join(relative))
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    pub fn sha256(bytes: &[u8]) -> Sha256 {
        Sha256(sha2::Sha256::digest(bytes).into())
    }

    /// A FLAC file's bytes: `fLaC`, a STREAMINFO block, the given blocks,
    /// and `audio` as its frames.
    pub fn flac(extra: &[(u8, &[u8])], audio: &[u8]) -> Vec<u8> {
        let mut bytes = b"fLaC".to_vec();
        let mut blocks: Vec<(u8, Vec<u8>)> = vec![(0, streaminfo())];
        blocks.extend(extra.iter().map(|(kind, body)| (*kind, body.to_vec())));
        let count = blocks.len();
        for (i, (kind, body)) in blocks.into_iter().enumerate() {
            let last = if i + 1 == count { 0x80 } else { 0 };
            bytes.push(kind | last);
            bytes.extend(&(body.len() as u32).to_be_bytes()[1..]);
            bytes.extend(body);
        }
        bytes.extend(audio);
        bytes
    }

    /// A STREAMINFO block for 44.1 kHz stereo 16-bit audio.
    fn streaminfo() -> Vec<u8> {
        let mut block = Vec::new();
        block.extend(4096u16.to_be_bytes()); // min block size
        block.extend(4096u16.to_be_bytes()); // max block size
        block.extend([0, 0, 0]); // min frame size: unknown
        block.extend([0, 0, 0]); // max frame size: unknown
        // 20 bits sample rate, 3 bits channels - 1, 5 bits bps - 1, 36 bits
        // samples.
        let packed: u64 = (44_100u64 << 44) | (1 << 41) | (15 << 36) | 44_100;
        block.extend(packed.to_be_bytes());
        block.extend([0u8; 16]); // MD5: unset
        block
    }

    #[test]
    fn flac_files_have_an_audio_hash_of_their_frames_only() {
        let scratch = Scratch::new("hash");
        let audio = b"\xff\xf8 not really frames, but bytes after the metadata";
        let path = scratch.file("a.flac", &flac(&[(1, &[0; 32])], audio));
        let hashes = hash(&path).unwrap();
        let bytes = fs::read(&path).unwrap();
        assert_eq!(hashes.size, bytes.len() as u64);
        assert_eq!(hashes.sha256, sha256(&bytes));
        assert_eq!(hashes.audio_sha256, Some(sha256(audio)));

        // More metadata, same audio.
        let retagged = scratch.file("b.flac", &flac(&[(4, &[1; 300]), (1, &[0; 9])], audio));
        let other = hash(&retagged).unwrap();
        assert_ne!(other.sha256, hashes.sha256);
        assert_eq!(other.audio_sha256, hashes.audio_sha256);

        // An ID3v2 tag in front is skipped.
        let mut id3 = b"ID3\x04\x00\x00\x00\x00\x00\x05hello".to_vec();
        id3.extend(flac(&[], audio));
        let tagged = scratch.file("c.flac", &id3);
        assert_eq!(hash(&tagged).unwrap().audio_sha256, Some(sha256(audio)));

        // Larger than a chunk.
        let long: Vec<u8> = (0..CHUNK * 2 + 7).map(|i| i as u8).collect();
        let big = scratch.file("d.flac", &flac(&[], &long));
        assert_eq!(hash(&big).unwrap().audio_sha256, Some(sha256(&long)));
    }

    #[test]
    fn other_files_have_no_audio_hash() {
        let scratch = Scratch::new("not-flac");
        for (name, content) in [
            ("cover.jpg", &b"\xff\xd8\xff\xe0"[..]),
            ("empty", b""),
            ("short", b"fL"),
            // Metadata that runs past the end.
            ("truncated.flac", b"fLaC\x80\x00\x01\x00abc"),
        ] {
            let path = scratch.file(name, content);
            let hashes = hash(&path).unwrap();
            assert_eq!(hashes.audio_sha256, None, "{name}");
            assert_eq!(hashes.sha256, sha256(content), "{name}");
        }
    }

    #[test]
    fn temp_files_are_short_hidden_and_removed_unless_placed() {
        let scratch = Scratch::new("temp");
        let mut temp = TempFile::create_in(&scratch.0).unwrap();
        let name = temp
            .path()
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        assert!(
            name.starts_with(TEMP_PREFIX) && name.ends_with(TEMP_SUFFIX),
            "{name}"
        );
        assert_eq!(name.len(), 19);
        temp.file.write_all(b"draft").unwrap();
        assert_eq!(temp.finish().unwrap().sha256, sha256(b"draft"));
        drop(temp);
        assert!(scratch.names("").is_empty());

        let mut temp = TempFile::create_in(&scratch.0).unwrap();
        temp.file.write_all(b"final").unwrap();
        temp.finish().unwrap();
        temp.place_new(&scratch.0.join("final.txt")).unwrap();
        assert_eq!(scratch.names(""), ["final.txt"]);
    }

    #[test]
    fn a_new_name_is_never_written_over() {
        let scratch = Scratch::new("rename");
        let from = scratch.file("from", b"new");
        let to = scratch.file("to", b"old");
        let error = rename_new(&from, &to).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&to).unwrap(), b"old");
        assert_eq!(fs::read(&from).unwrap(), b"new");
        rename_new(&from, &scratch.0.join("free")).unwrap();
        assert_eq!(scratch.names(""), ["free", "to"]);
    }
}
