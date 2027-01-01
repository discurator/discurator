//! Scanning a Media library's tree (`scan`, GLOSSARY: Scan): every file
//! under the root, hashed, and an audio file's tags and properties read,
//! touching nothing. The protocol's `scans` module says what is skipped and
//! how the files reach the server.
//!
//! - **The walk** goes folder by folder in name order, so the files come in
//!   a stable order. Symbolic links aren't followed (a link to a folder
//!   could loop, or reach outside the library), and neither is anything
//!   that isn't a plain file or folder. A name that isn't UTF-8 can't be a
//!   path the server keeps, so it is skipped and logged.
//! - **Tags** are read with lofty, whatever the format, and reported by
//!   their Vorbis comment names: FLAC's, Ogg's and Opus's comments as they
//!   are; an MP3's ID3v2 frames and an MP4's atoms by lofty's mapping
//!   (Picard's), with `TXXX` frames and freeform atoms it doesn't map by
//!   their own description (`TXXX:DISCOGS_RELEASE_ID` is
//!   `DISCOGS_RELEASE_ID`); any other format's tags by lofty's mapping.
//!   Pictures aren't read. Values are cut at
//!   [`TAG_VALUE_MAX_BYTES`](discurator_protocol::scans::TAG_VALUE_MAX_BYTES).
//! - **Several files at once** (#559). The walk lists folders on one
//!   thread, in name order, and hands each file to a pool of
//!   [`Threads`] workers, which read it: its metadata, its hashes, its
//!   tags, and a rip log's or cue sheet's text, kept from the hashing pass
//!   rather than read again. What they read comes back in the walk's order,
//!   so the batches are the same whatever the threads: only the speed
//!   changes. At most a few files a thread are read ahead of the one the
//!   batches wait for, so a slow file holds up little memory. One thread
//!   reads one file at a time, as a spinning disk wants.
//! - **Cancelling** stops between two files: the walk stops listing, the
//!   workers stop taking files (those under way finish, and are dropped),
//!   and nothing after the cancel is sent.
//! - **Going on after a file** ([`Tree::after`]): what comes up to it in the
//!   walk's order isn't listed again, so a long read that was cut off costs
//!   only what is left.
//! - **Listing only** ([`list`]) walks the same way, and hashes each file's
//!   path, size and times instead of its content.
//! - **Whether the Agent could change each file** (`writable`, #1095):
//!   whether its user may write and search the file's folder, which a
//!   rewrite, a move and trashing all need, since each replaces or removes
//!   the folder's entry; the file's own mode doesn't matter. Asked of the
//!   system (`access`), changing nothing. Albums put in the tree by
//!   another user often aren't, which the root's check at startup can't
//!   see.
//! - **A file that can't be read** (gone since it was listed, unreadable,
//!   or one whose reading panicked) is logged and left out, as if it
//!   weren't there.

use std::{
    fs::{self, File},
    io,
    panic::{self, AssertUnwindSafe},
    path::{Path, PathBuf},
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    time::UNIX_EPOCH,
};

use discurator_protocol::{
    AudioProperties, Excluded, OperationOutcome, ScanSummary, ScannedFile, VorbisComment,
    scans::{self, BATCH_BYTES, BATCH_FILES, TAG_VALUE_MAX_BYTES, TAGS_MAX},
};
use lofty::{
    config::ParseOptions,
    file::{AudioFile, FileType, TaggedFileExt},
    id3::v2::Frame,
    mp4::{AtomData, AtomIdent, Mp4Codec, Mp4File},
    mpeg::MpegFile,
    probe::Probe,
    tag::{ItemValue, SplitTag, Tag, TagType},
};

use sha2::Digest;

use crate::{files, library_roots::LibraryRoots, threads::Threads};

/// The extensions of the files whose tags a Scan reads: every audio format
/// lofty knows, whether Discurator tags it or keeps it as it is.
const AUDIO_EXTENSIONS: &[&str] = &[
    "flac", "mp3", "m4a", "m4b", "mp4", "aac", "ogg", "oga", "opus", "spx", "ape", "wv", "wav",
    "aif", "aiff", "aifc", "mpc", "tta", "wma", "dsf", "dff",
];

/// How many files a thread may have read, or be reading, ahead of the one
/// the batches wait for.
const AHEAD: usize = 4;

/// What to scan.
#[derive(Clone, Copy)]
pub struct Tree<'a> {
    pub path: &'a str,
    pub excluded: &'a [String],
    /// The file to go on after, relative to `path`.
    pub after: Option<&'a str>,
}

impl<'a> Tree<'a> {
    /// The whole tree under `path`.
    pub fn all(path: &'a str, excluded: &'a [String]) -> Self {
        Self {
            path,
            excluded,
            after: None,
        }
    }

    /// Its folder, within the roots, what kept it from being looked at, and
    /// its Excluded paths. Why it is refused, for one outside the roots, one
    /// that isn't a folder, or Excluded paths that don't parse.
    fn checked(
        &self,
        roots: &LibraryRoots,
    ) -> Result<(PathBuf, Option<io::Error>, Excluded), String> {
        let path = self.path;
        let root = roots
            .check(Path::new(path))
            .map_err(|error| format!("{path}: {error}"))?;
        let excluded = Excluded::parse(self.excluded)?;
        match fs::symlink_metadata(&root) {
            Ok(metadata) if metadata.is_dir() => Ok((root, None, excluded)),
            Ok(_) => Err(format!("{path} isn't a folder")),
            Err(error) => Ok((root, Some(error), excluded)),
        }
    }

    /// The levels of the file to go on after.
    fn after(&self) -> Vec<&'a str> {
        self.after
            .map(|after| after.split('/').collect())
            .unwrap_or_default()
    }
}

/// Say how many files are in `tree`, how big they are, and what changes with
/// any of them (the module docs), reading none. None in a folder that isn't
/// there. Failed if a folder or a file's metadata can't be read, but for a
/// file that is gone since it was listed.
pub fn list(roots: &LibraryRoots, tree: Tree<'_>, cancel: &AtomicBool) -> OperationOutcome {
    let (root, missing, excluded) = match tree.checked(roots) {
        Ok(checked) => checked,
        Err(message) => return OperationOutcome::Refused { message },
    };
    let mut summary = ScanSummary::default();
    let mut listing = sha2::Sha256::new();
    if let Some(error) = missing {
        if error.kind() != io::ErrorKind::NotFound {
            return OperationOutcome::Failed {
                message: format!("couldn't read {}: {error}", tree.path),
            };
        }
    } else {
        let walked = Walk {
            excluded: &excluded,
            cancel,
            file: |path: PathBuf, relative: String| {
                let metadata = match fs::symlink_metadata(&path) {
                    Ok(metadata) => metadata,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
                    Err(error) => return Err(Stop::Unreadable(relative, error)),
                };
                summary.files += 1;
                summary.bytes += metadata.len();
                listing.update((relative.len() as u64).to_be_bytes());
                listing.update(&relative);
                listing.update(metadata.len().to_be_bytes());
                listing.update(times(&metadata));
                Ok(())
            },
        }
        .folder(&root, "", &tree.after());
        if let Err(stop) = walked {
            return stop.outcome(tree.path, summary.files);
        }
    }
    summary.listing = Some(discurator_protocol::Sha256(listing.finalize().into()));
    OperationOutcome::scanned(summary)
}

/// When a file was last written to and, where the system says, when anything
/// about it last changed: a tagger that puts the first back can't the second.
fn times(metadata: &fs::Metadata) -> Vec<u8> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        [
            metadata.mtime(),
            metadata.mtime_nsec(),
            metadata.ctime(),
            metadata.ctime_nsec(),
        ]
        .iter()
        .flat_map(|part| part.to_be_bytes())
        .collect()
    }
    #[cfg(not(unix))]
    {
        metadata
            .modified()
            .ok()
            .and_then(|modified| modified.duration_since(UNIX_EPOCH).ok())
            .map_or_else(Vec::new, |since| since.as_nanos().to_be_bytes().to_vec())
    }
}

/// Scan `tree` with `threads` reading files, sending what it finds to `send`
/// in batches; see the module docs. Done with how many files it sent; refused
/// for a path outside the roots or Excluded paths that don't parse; failed if
/// a folder can't be read or `cancel` was set.
pub fn scan(
    roots: &LibraryRoots,
    tree: Tree<'_>,
    threads: Threads,
    cancel: &AtomicBool,
    mut send: impl FnMut(Vec<ScannedFile>),
) -> OperationOutcome {
    let path = tree.path;
    let (root, missing, excluded) = match tree.checked(roots) {
        Ok(checked) => checked,
        Err(message) => return OperationOutcome::Refused { message },
    };
    if let Some(error) = missing {
        return OperationOutcome::Refused {
            message: format!("{path}: {error}"),
        };
    }
    tracing::info!(
        path,
        threads = threads.get(),
        from = threads.source(),
        "scanning"
    );
    let mut batches = Batches {
        batch: Vec::new(),
        batch_bytes: 0,
        summary: ScanSummary::default(),
        send: &mut send,
    };
    let after = tree.after();
    match read_in_order(
        (&root, &excluded, &after),
        threads.get(),
        cancel,
        &mut |file| batches.add(file),
    ) {
        Ok(()) => {
            batches.flush();
            OperationOutcome::scanned(batches.summary)
        }
        Err(stop) => stop.outcome(path, batches.summary.files),
    }
}

enum Stop {
    Cancelled,
    /// A folder (relative) that couldn't be listed.
    Unreadable(String, io::Error),
}

impl Stop {
    /// How a scan of `path` that stopped after `files` files ends.
    fn outcome(self, path: &str, files: u64) -> OperationOutcome {
        OperationOutcome::Failed {
            message: match self {
                Self::Cancelled => {
                    format!("stopped after {files} files: the Scan didn't finish")
                }
                Self::Unreadable(folder, error) => format!(
                    "couldn't read {}: {error}",
                    if folder.is_empty() { path } else { &folder }
                ),
            },
        }
    }
}

/// A file for a worker to read, and where to put what it read.
struct Work {
    path: PathBuf,
    relative: String,
    read: SyncSender<io::Result<ScannedFile>>,
}

/// A file handed to the workers, in the walk's order: what they read of it
/// comes on `read`, or nothing if they dropped it, being cancelled.
struct Pending {
    relative: String,
    read: Receiver<io::Result<ScannedFile>>,
}

/// Walk the tree under `root` after the file `after`, reading its files on `threads` workers, and
/// hand each to `add` in the walk's order (the module docs).
fn read_in_order(
    (root, excluded, after): (&Path, &Excluded, &[&str]),
    threads: usize,
    cancel: &AtomicBool,
    add: &mut dyn FnMut(ScannedFile),
) -> Result<(), Stop> {
    let (work, queue) = mpsc::sync_channel::<Work>(threads);
    let queue = Mutex::new(queue);
    let (order, pending) = mpsc::sync_channel::<Pending>(threads * AHEAD);
    std::thread::scope(|scope| {
        for _ in 0..threads {
            let queue = &queue;
            scope.spawn(move || {
                loop {
                    let next = queue.lock().unwrap_or_else(PoisonError::into_inner).recv();
                    let Ok(Work {
                        path,
                        relative,
                        read: answer,
                    }) = next
                    else {
                        return;
                    };
                    // Dropped: nothing after a cancel is read.
                    if cancel.load(Ordering::Acquire) {
                        continue;
                    }
                    let file = panic::catch_unwind(AssertUnwindSafe(|| read(&path, &relative)))
                        .unwrap_or_else(|panic| {
                            let what = panic
                                .downcast_ref::<&str>()
                                .copied()
                                .or_else(|| panic.downcast_ref::<String>().map(String::as_str))
                                .unwrap_or("without a message");
                            Err(io::Error::other(format!("reading it panicked: {what}")))
                        });
                    let _ = answer.send(file);
                }
            });
        }
        let walker = scope.spawn(move || {
            // Give each file to the workers, and its place in the order to
            // the batches. Either gone means the Scan has stopped.
            let file = |path: PathBuf, relative: String| {
                let (answer, read) = mpsc::sync_channel(1);
                let next = Work {
                    path,
                    relative: relative.clone(),
                    read: answer,
                };
                work.send(next).map_err(|_| Stop::Cancelled)?;
                order
                    .send(Pending { relative, read })
                    .map_err(|_| Stop::Cancelled)
            };
            Walk {
                excluded,
                cancel,
                file,
            }
            .folder(root, "", after)
        });
        let mut stopped = None;
        for file in pending.iter() {
            if cancel.load(Ordering::Acquire) {
                stopped = Some(Stop::Cancelled);
                break;
            }
            match file.read.recv() {
                Ok(Ok(read)) => add(read),
                Ok(Err(error)) => {
                    tracing::warn!(path = file.relative, %error, "couldn't read a file");
                }
                Err(_) => {
                    stopped = Some(Stop::Cancelled);
                    break;
                }
            }
        }
        // A walk still going finds no one to hand its files to, and stops.
        drop(pending);
        let walked = walker
            .join()
            .unwrap_or_else(|panic| panic::resume_unwind(panic));
        match stopped {
            Some(stop) => Err(stop),
            None => walked,
        }
    })
}

/// The walk: it lists folders, and hands their files on to `file`.
struct Walk<'a, F: FnMut(PathBuf, String) -> Result<(), Stop>> {
    excluded: &'a Excluded,
    cancel: &'a AtomicBool,
    file: F,
}

impl<F: FnMut(PathBuf, String) -> Result<(), Stop>> Walk<'_, F> {
    /// Everything in the folder `at`, which is `relative` under the root,
    /// that comes after the file `after`, by its levels under it (none for
    /// everything).
    fn folder(&mut self, at: &Path, relative: &str, after: &[&str]) -> Result<(), Stop> {
        let unreadable = |error| Stop::Unreadable(relative.to_owned(), error);
        let mut entries: Vec<(String, fs::DirEntry)> = Vec::new();
        for entry in fs::read_dir(at).map_err(unreadable)? {
            let entry = entry.map_err(|error| Stop::Unreadable(relative.to_owned(), error))?;
            match entry.file_name().into_string() {
                Ok(name) => entries.push((name, entry)),
                Err(name) => {
                    tracing::warn!(folder = relative, ?name, "skipped a name that isn't UTF-8")
                }
            }
        }
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        for (name, entry) in entries {
            if self.cancel.load(Ordering::Acquire) {
                return Err(Stop::Cancelled);
            }
            if scans::skipped(&name) {
                continue;
            }
            // What is left to skip of `after` inside this entry.
            let within = match after.split_first() {
                Some((level, _)) if name.as_str() < *level => continue,
                Some((level, rest)) if name == *level => {
                    if rest.is_empty() {
                        continue;
                    }
                    rest
                }
                _ => &[],
            };
            let path = if relative.is_empty() {
                name.clone()
            } else {
                format!("{relative}/{name}")
            };
            if self.excluded.excludes(&path) {
                continue;
            }
            // Not followed: a link is neither a file nor a folder here.
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                self.folder(&entry.path(), &path, within)?;
            } else if kind.is_file() {
                (self.file)(entry.path(), path)?;
            }
        }
        Ok(())
    }
}

/// The batches sent so far, and the one being filled.
struct Batches<'a, F: FnMut(Vec<ScannedFile>)> {
    batch: Vec<ScannedFile>,
    batch_bytes: usize,
    summary: ScanSummary,
    send: &'a mut F,
}

impl<F: FnMut(Vec<ScannedFile>)> Batches<'_, F> {
    fn add(&mut self, file: ScannedFile) {
        self.batch_bytes += estimate(&file);
        self.summary.files += 1;
        self.summary.bytes += file.hashes.size;
        self.batch.push(file);
        if self.batch.len() >= BATCH_FILES || self.batch_bytes >= BATCH_BYTES {
            self.flush();
        }
    }

    fn flush(&mut self) {
        if !self.batch.is_empty() {
            (self.send)(std::mem::take(&mut self.batch));
            self.batch_bytes = 0;
        }
    }
}

/// About how much JSON `file` comes to.
fn estimate(file: &ScannedFile) -> usize {
    300 + file.path.len()
        + file.text.as_ref().map_or(0, |text| text.len() * 2)
        + file
            .tags
            .iter()
            .map(|tag| tag.name.len() + tag.value.len() + 24)
            .sum::<usize>()
}

/// The file at `path` (`relative` under the root), hashed, with its tags
/// and properties if it is audio lofty can read, and its text if it is a
/// rip log or cue sheet: kept as it is hashed, not read again.
fn read(path: &Path, relative: &str) -> io::Result<ScannedFile> {
    let metadata = fs::metadata(path)?;
    let modified_ms = metadata
        .modified()
        .ok()
        .and_then(|modified| modified.duration_since(UNIX_EPOCH).ok())
        .and_then(|since| i64::try_from(since.as_millis()).ok());
    let extension = relative
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase());
    let texty = extension
        .as_deref()
        .is_some_and(|extension| scans::TEXT_EXTENSIONS.contains(&extension))
        && metadata.len() <= scans::TEXT_MAX_BYTES as u64;
    let mut bytes = Vec::new();
    let hashes = files::hash_open_with(&mut File::open(path)?, |chunk| {
        if texty && bytes.len() <= scans::TEXT_MAX_BYTES {
            bytes.extend_from_slice(chunk);
        }
    })?;
    let audio_like = hashes.format.is_some()
        || extension
            .as_deref()
            .is_some_and(|extension| AUDIO_EXTENSIONS.contains(&extension));
    let (tags, audio) = match audio_like.then(|| tags_of(path)).flatten() {
        Some((tags, audio)) => (tags, Some(audio)),
        None => (Vec::new(), None),
    };
    // It may have grown since its metadata was read.
    let text = (texty && hashes.size <= scans::TEXT_MAX_BYTES as u64).then(|| decode_text(&bytes));
    Ok(ScannedFile {
        path: relative.to_owned(),
        hashes,
        modified_ms,
        tags,
        audio,
        text,
        writable: writable(path, &metadata),
    })
}

/// Whether the Agent could rewrite, move and trash the file at `path`
/// (`metadata` its own), checked without changing anything. Each of those
/// replaces or removes its entry in its folder (a rewrite writes a copy
/// beside it and renames it over), so it is the folder that must let the
/// Agent's user write and search it; the file's own mode doesn't matter.
/// In a folder with the sticky bit (`/tmp`'s), only the file's owner, the
/// folder's or root may rename or remove it. A read-only filesystem fails
/// `access` too. `None` where this isn't Unix.
fn writable(path: &Path, metadata: &fs::Metadata) -> Option<bool> {
    #[cfg(unix)]
    {
        use std::{
            ffi::CString,
            os::unix::{ffi::OsStrExt, fs::MetadataExt},
        };
        let folder = path.parent()?;
        let folder = if folder.as_os_str().is_empty() {
            Path::new(".")
        } else {
            folder
        };
        let name = CString::new(folder.as_os_str().as_bytes()).ok()?;
        // SAFETY: `name` is a NUL-terminated string that outlives the call.
        if unsafe { libc::access(name.as_ptr(), libc::W_OK | libc::X_OK) } != 0 {
            return Some(false);
        }
        const STICKY: u32 = 0o1000;
        let folder_metadata = fs::metadata(folder).ok()?;
        if folder_metadata.mode() & STICKY != 0 {
            // SAFETY: geteuid has no preconditions and can't fail.
            let user = unsafe { libc::geteuid() };
            return Some(user == 0 || user == folder_metadata.uid() || user == metadata.uid());
        }
        Some(true)
    }
    #[cfg(not(unix))]
    {
        let _ = (path, metadata);
        None
    }
}

/// A rip log's or cue sheet's text: UTF-16 by its byte order mark (as EAC
/// writes its logs), UTF-8 (a BOM dropped), or else Windows-1252, as older
/// rippers on Windows wrote them. NULs are dropped.
pub fn decode_text(bytes: &[u8]) -> String {
    let utf16 = |bytes: &[u8], little: bool| {
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| {
                if little {
                    u16::from_le_bytes(*pair)
                } else {
                    u16::from_be_bytes(*pair)
                }
            })
            .collect();
        String::from_utf16_lossy(&units)
    };
    let text = if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        utf16(rest, true)
    } else if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        utf16(rest, false)
    } else {
        let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
        match std::str::from_utf8(bytes) {
            Ok(text) => text.to_owned(),
            Err(_) => bytes.iter().map(|&byte| windows_1252(byte)).collect(),
        }
    };
    text.replace('\0', "")
}

/// A Windows-1252 byte as the character it is.
fn windows_1252(byte: u8) -> char {
    const HIGH: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž',
        '\u{8f}', '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}',
        'ž', 'Ÿ',
    ];
    match byte {
        0x80..=0x9F => HIGH[(byte - 0x80) as usize],
        _ => char::from(byte),
    }
}

/// The tags and properties of the audio file at `path`, if lofty can read
/// it.
pub fn tags_of(path: &Path) -> Option<(Vec<VorbisComment>, AudioProperties)> {
    let options = ParseOptions::new().read_cover_art(false);
    let tagged = Probe::open(path)
        .ok()?
        .options(options)
        .guess_file_type()
        .ok()?
        .read()
        .ok()?;
    let properties = tagged.properties();
    let file_type = tagged.file_type();
    let mut lossless = match file_type {
        FileType::Flac | FileType::Ape | FileType::WavPack | FileType::Wav | FileType::Aiff => {
            Some(true)
        }
        FileType::Mpeg
        | FileType::Vorbis
        | FileType::Opus
        | FileType::Speex
        | FileType::Mpc
        | FileType::Aac => Some(false),
        _ => None,
    };
    let mut tags = Tags::default();
    match file_type {
        // Their comments as they are, every name kept.
        FileType::Flac | FileType::Vorbis | FileType::Opus | FileType::Speex => {
            for tag in tagged.tags() {
                if tag.tag_type() == TagType::VorbisComments {
                    // The generic tag lost the names lofty doesn't map:
                    // read them from the file itself.
                    if let Some(comments) = vorbis_comments(path, file_type) {
                        for (name, value) in comments {
                            tags.push(&name, &value);
                        }
                    }
                }
            }
        }
        FileType::Mpeg => {
            if let Some(id3v2) = File::open(path)
                .ok()
                .and_then(|mut file| MpegFile::read_from(&mut file, options).ok())
                .and_then(|mp3| mp3.id3v2().cloned())
            {
                let (rest, items) = id3v2.split_tag();
                tags.generic(&items);
                for frame in &*rest {
                    if let Frame::UserText(text) = frame {
                        tags.push(&text.description.to_ascii_uppercase(), &text.content);
                    }
                }
            }
        }
        FileType::Mp4 => {
            if let Some(mp4) = File::open(path)
                .ok()
                .and_then(|mut file| Mp4File::read_from(&mut file, options).ok())
            {
                lossless = mp4
                    .properties()
                    .codec()
                    .map(|codec| matches!(codec, Mp4Codec::ALAC | Mp4Codec::FLAC));
                if let Some(ilst) = mp4.ilst().cloned() {
                    let (rest, items) = ilst.split_tag();
                    tags.generic(&items);
                    for atom in &*rest {
                        if let AtomIdent::Freeform { name, .. } = atom.ident() {
                            for data in atom.data() {
                                if let AtomData::UTF8(value) = data {
                                    tags.push(&name.to_ascii_uppercase(), value);
                                }
                            }
                        }
                    }
                }
            }
        }
        _ => {}
    }
    // Anything else, and a format above whose tag couldn't be read as
    // itself: lofty's mapping of every tag it has.
    if tags.comments.is_empty() {
        for tag in tagged.tags() {
            tags.generic(tag);
        }
    }
    let audio = AudioProperties {
        duration_ms: u64::try_from(properties.duration().as_millis()).unwrap_or(u64::MAX),
        sample_rate: properties.sample_rate(),
        bits_per_sample: properties.bit_depth(),
        channels: properties.channels(),
        bitrate_kbps: properties.audio_bitrate(),
        lossless,
    };
    Some((tags.comments, audio))
}

/// A FLAC or Ogg file's Vorbis comments, read as that format.
fn vorbis_comments(path: &Path, file_type: FileType) -> Option<Vec<(String, String)>> {
    use lofty::{
        flac::FlacFile,
        ogg::{OpusFile, SpeexFile, VorbisFile},
    };
    let mut file = File::open(path).ok()?;
    let options = ParseOptions::new()
        .read_cover_art(false)
        .read_properties(false);
    let pairs = |comments: &lofty::ogg::tag::VorbisComments| {
        comments
            .items()
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .collect::<Vec<_>>()
    };
    match file_type {
        FileType::Flac => FlacFile::read_from(&mut file, options)
            .ok()?
            .vorbis_comments()
            .map(pairs),
        FileType::Vorbis => Some(pairs(
            VorbisFile::read_from(&mut file, options)
                .ok()?
                .vorbis_comments(),
        )),
        FileType::Opus => Some(pairs(
            OpusFile::read_from(&mut file, options)
                .ok()?
                .vorbis_comments(),
        )),
        FileType::Speex => Some(pairs(
            SpeexFile::read_from(&mut file, options)
                .ok()?
                .vorbis_comments(),
        )),
        _ => None,
    }
}

/// The tags read so far, by Vorbis comment names.
#[derive(Default)]
struct Tags {
    comments: Vec<VorbisComment>,
}

impl Tags {
    /// `name` (upper case) is `value`, unless the name can't be a Vorbis
    /// comment's, the value is empty, or there are enough already.
    fn push(&mut self, name: &str, value: &str) {
        let name = name.trim().to_ascii_uppercase();
        let value = value.trim_matches('\0').trim();
        if value.is_empty() || !VorbisComment::valid_name(&name) || self.comments.len() >= TAGS_MAX
        {
            return;
        }
        // ID3v2.4 keeps several values in one frame, NUL between them.
        for value in value.split('\0').filter(|value| !value.is_empty()) {
            if self.comments.len() < TAGS_MAX {
                self.comments
                    .push(VorbisComment::new(name.clone(), cut(value)));
            }
        }
    }

    /// The items of lofty's generic `tag`, by their Vorbis comment names.
    fn generic(&mut self, tag: &Tag) {
        for item in tag.items() {
            let Some(name) = item.key().map_key(TagType::VorbisComments) else {
                continue;
            };
            if let ItemValue::Text(value) | ItemValue::Locator(value) = item.value() {
                self.push(name, value);
            }
        }
    }
}

/// `value`, cut to [`TAG_VALUE_MAX_BYTES`] at a character boundary.
fn cut(value: &str) -> String {
    if value.len() <= TAG_VALUE_MAX_BYTES {
        return value.to_owned();
    }
    let mut end = TAG_VALUE_MAX_BYTES;
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    value[..end].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{files::tests::Scratch, fixtures, testing};

    fn roots(root: &Path) -> LibraryRoots {
        LibraryRoots::new(vec![root.to_owned()]).unwrap()
    }

    fn put(root: &Path, relative: &str, content: &[u8]) {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn tagged_flac(comments: &[(&str, &str)]) -> Vec<u8> {
        let tone = testing::sine(44_100, 440.0, -20.0, 0.5);
        let flac = testing::verbatim_flac(44_100, &[tone.clone(), tone]);
        let dir = Scratch::new("scan-tagged");
        let path = dir.0.join("t.flac");
        fs::write(&path, flac).unwrap();
        let set: Vec<VorbisComment> = comments
            .iter()
            .map(|(name, value)| VorbisComment::new(*name, *value))
            .collect();
        let mut file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        crate::flac::write_tags(&mut file, &set, &[]).unwrap();
        drop(file);
        fs::read(&path).unwrap()
    }

    fn run(root: &Path, excluded: &[&str]) -> (OperationOutcome, Vec<ScannedFile>) {
        let (outcome, batches) = batches(root, excluded, 3);
        (outcome, batches.into_iter().flatten().collect())
    }

    /// Scan `root` with `threads` reading; the batches as sent.
    fn batches(
        root: &Path,
        excluded: &[&str],
        threads: usize,
    ) -> (OperationOutcome, Vec<Vec<ScannedFile>>) {
        let mut sent = Vec::new();
        let excluded: Vec<String> = excluded.iter().map(|p| (*p).to_owned()).collect();
        let outcome = scan(
            &roots(root),
            Tree::all(root.to_str().unwrap(), &excluded),
            Threads::exactly(threads),
            &AtomicBool::new(false),
            |batch| sent.push(batch),
        );
        (outcome, sent)
    }

    #[test]
    fn the_batches_are_the_same_whatever_the_threads() {
        let scratch = Scratch::new("scan-threads");
        let root = scratch.0.clone();
        fixtures::library::build(&root, &fixtures::library::Ids::default());
        fixtures::library::many(&root.join("Many"), 150, 3);
        put(&root, "Many/rip.log", b"Exact Audio Copy");
        let (outcome, one) = batches(&root, &["Audiobooks/"], 1);
        assert!(
            one.len() >= 3,
            "several batches: {} files in {}",
            one.iter().map(Vec::len).sum::<usize>(),
            one.len()
        );
        for threads in [2, 4, 16] {
            let (again, many) = batches(&root, &["Audiobooks/"], threads);
            assert_eq!(again, outcome);
            assert!(many == one, "{threads} threads sent other batches");
        }
    }

    #[test]
    fn cancelling_part_way_sends_nothing_after_it() {
        let scratch = Scratch::new("scan-cancel");
        let root = scratch.0.clone();
        for index in 0..(BATCH_FILES * 3) {
            put(&root, &format!("a/{index:04}.txt"), b"x");
        }
        let cancel = AtomicBool::new(false);
        let mut sent = Vec::new();
        let outcome = scan(
            &roots(&root),
            Tree::all(root.to_str().unwrap(), &[]),
            Threads::exactly(4),
            &cancel,
            |batch| {
                sent.push(batch);
                cancel.store(true, Ordering::Release);
            },
        );
        assert_eq!(
            outcome,
            OperationOutcome::Failed {
                message: format!("stopped after {BATCH_FILES} files: the Scan didn't finish"),
            }
        );
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0][0].path, "a/0000.txt");
    }

    #[test]
    fn a_scan_reports_every_file_but_the_skipped_and_excluded() {
        let scratch = Scratch::new("scan-walk");
        let root = scratch.0.clone();
        put(
            &root,
            "Artist/Album/01.flac",
            &tagged_flac(&[("ALBUM", "Album"), ("DISCOGS_RELEASE_ID", "12")]),
        );
        put(&root, "Artist/Album/cover.jpg", b"jpeg");
        put(&root, "Artist/Album/.DS_Store", b"x");
        put(&root, ".discurator-trash/x/01.flac", b"x");
        put(&root, "Audiobooks/b/01.mp3", b"x");
        put(&root, "@eaDir/thumb.jpg", b"x");
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("Artist"), root.join("Link")).unwrap();
        let (outcome, found) = run(&root, &["Audiobooks/"]);
        let paths: Vec<&str> = found.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(paths, ["Artist/Album/01.flac", "Artist/Album/cover.jpg"]);
        assert_eq!(
            outcome,
            OperationOutcome::scanned(ScanSummary {
                files: 2,
                bytes: found.iter().map(|file| file.hashes.size).sum(),
                listing: None,
            })
        );
        let flac = &found[0];
        assert!(flac.hashes.format.is_some());
        let audio = flac.audio.as_ref().unwrap();
        assert_eq!(audio.lossless, Some(true));
        assert!(
            (400..=600).contains(&audio.duration_ms),
            "{}",
            audio.duration_ms
        );
        assert!(flac.tags.contains(&VorbisComment::new("ALBUM", "Album")));
        assert!(
            flac.tags
                .contains(&VorbisComment::new("DISCOGS_RELEASE_ID", "12")),
            "names lofty doesn't map are kept: {:?}",
            flac.tags
        );
        assert!(found[1].audio.is_none() && found[1].tags.is_empty());
    }

    #[test]
    fn every_format_has_its_tags_and_duration_read() {
        let scratch = Scratch::new("scan-formats");
        let root = scratch.0.clone();
        let tone = testing::sine(44_100, 440.0, -20.0, 1.0);
        for (name, bytes) in [
            ("a.mp3", fixtures::mp3(&tone, &tone)),
            ("a.ogg", fixtures::ogg_vorbis(&tone, &tone)),
            ("a.opus", fixtures::opus(&tone, &tone)),
            ("a.m4a", fixtures::m4a(&tone, &tone)),
        ] {
            put(&root, name, &bytes);
            let path = root.join(name);
            let format = files::hash(&path).unwrap().format.unwrap();
            let mut file = fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&path)
                .unwrap();
            crate::tags::write_tags(
                &mut file,
                format,
                &[
                    VorbisComment::new("ALBUM", "Album"),
                    VorbisComment::new(
                        "MUSICBRAINZ_ALBUMID",
                        "f0c1a3b2-0000-4000-8000-000000000001",
                    ),
                    VorbisComment::new("TRACKNUMBER", "3"),
                ],
                &[],
            )
            .unwrap();
        }
        let (_, found) = run(&root, &[]);
        assert_eq!(found.len(), 4);
        for file in &found {
            let audio = file
                .audio
                .as_ref()
                .unwrap_or_else(|| panic!("{}", file.path));
            assert!(
                (900..=1200).contains(&audio.duration_ms),
                "{}: {}",
                file.path,
                audio.duration_ms
            );
            for wanted in ["ALBUM", "MUSICBRAINZ_ALBUMID", "TRACKNUMBER"] {
                assert!(
                    file.tags.iter().any(|tag| tag.name == wanted),
                    "{}: no {wanted} in {:?}",
                    file.path,
                    file.tags
                );
            }
        }
        let m4a = found.iter().find(|file| file.path == "a.m4a").unwrap();
        assert_eq!(m4a.audio.as_ref().unwrap().lossless, Some(true), "ALAC");
        let mp3 = found.iter().find(|file| file.path == "a.mp3").unwrap();
        assert_eq!(mp3.audio.as_ref().unwrap().lossless, Some(false));
    }

    #[test]
    fn a_root_outside_the_allowed_ones_is_refused_and_cancelling_stops() {
        let scratch = Scratch::new("scan-refused");
        let root = scratch.0.clone();
        put(&root, "a/01.txt", b"x");
        let outcome = scan(
            &LibraryRoots::new(vec![root.join("elsewhere")]).unwrap(),
            Tree::all(root.to_str().unwrap(), &[]),
            Threads::default(),
            &AtomicBool::new(false),
            |_| {},
        );
        assert!(
            matches!(outcome, OperationOutcome::Refused { .. }),
            "{outcome:?}"
        );
        let outcome = scan(
            &roots(&root),
            Tree::all(root.to_str().unwrap(), &[]),
            Threads::default(),
            &AtomicBool::new(true),
            |_| {},
        );
        assert!(
            matches!(outcome, OperationOutcome::Failed { .. }),
            "{outcome:?}"
        );
        let outcome = scan(
            &roots(&root),
            Tree::all(root.to_str().unwrap(), &["".to_owned()]),
            Threads::default(),
            &AtomicBool::new(false),
            |_| {},
        );
        assert!(
            matches!(outcome, OperationOutcome::Refused { .. }),
            "{outcome:?}"
        );
    }

    #[test]
    fn it_goes_on_after_any_file() {
        let scratch = Scratch::new("scan-after");
        let root = scratch.0.clone();
        // `a-b` sorts between the folder `a` and the files in it by whole
        // paths, and after them in the walk.
        for path in [
            "a/1.txt",
            "a/2/x.txt",
            "a/2.txt",
            "a-b/1.txt",
            "b.txt",
            "z/1.txt",
        ] {
            put(&root, path, path.as_bytes());
        }
        let path = root.to_str().unwrap();
        let from = |after: Option<&str>| {
            let mut found = Vec::new();
            let tree = Tree {
                after,
                ..Tree::all(path, &[])
            };
            let never = AtomicBool::new(false);
            let outcome = scan(&roots(&root), tree, Threads::exactly(2), &never, |batch| {
                found.extend(batch.into_iter().map(|file| file.path));
            });
            let OperationOutcome::Done {
                scanned: Some(sent),
                ..
            } = outcome
            else {
                panic!("{outcome:?}")
            };
            assert_eq!(sent.files as usize, found.len());
            found
        };
        let all = from(None);
        assert_eq!(all.len(), 6);
        for (index, after) in all.iter().enumerate() {
            assert_eq!(from(Some(after)), all[index + 1..], "after {after}");
        }
        // One that is gone by now, and the folder with it.
        assert_eq!(
            from(Some("a/2/y/3.txt")),
            all[all.iter().position(|it| it == "a/2/x.txt").unwrap() + 1..]
        );
        assert_eq!(from(Some("zz")), Vec::<String>::new());
    }

    #[test]
    fn a_listing_changes_with_any_file_and_reads_none() {
        let scratch = Scratch::new("scan-list");
        let root = scratch.0.join("music");
        let never = AtomicBool::new(false);
        let listed = || {
            let outcome = list(
                &roots(&scratch.0),
                Tree::all(root.to_str().unwrap(), &["Audiobooks".to_owned()]),
                &never,
            );
            let OperationOutcome::Done {
                scanned: Some(summary),
                ..
            } = outcome
            else {
                panic!("{outcome:?}")
            };
            (summary.files, summary.bytes, summary.listing.unwrap())
        };
        let (files, bytes, nothing) = listed();
        assert_eq!((files, bytes), (0, 0), "the folder isn't there");
        put(&root, "A/1.txt", b"one");
        put(&root, "A/2.txt", b"three");
        let first = listed();
        assert_eq!((first.0, first.1), (2, 8));
        assert_ne!(first.2, nothing);
        put(&root, ".discurator-trash/x/1.txt", b"trash");
        put(&root, "Audiobooks/1.txt", b"excluded");
        assert_eq!(listed(), first);
        // Other bytes, with the size and the modification time as they were.
        let file = root.join("A/1.txt");
        let modified = fs::metadata(&file).unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(&file, b"two").unwrap();
        File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        let second = listed();
        assert_eq!((second.0, second.1), (2, 8));
        assert_ne!(second.2, first.2);
        fs::rename(&file, root.join("A/3.txt")).unwrap();
        assert_ne!(listed().2, second.2);
        // Cancelled, and outside the roots.
        let cancelled = AtomicBool::new(true);
        let tree = Tree::all(root.to_str().unwrap(), &[]);
        assert!(matches!(
            list(&roots(&scratch.0), tree, &cancelled),
            OperationOutcome::Failed { .. }
        ));
        assert!(matches!(
            list(&roots(&scratch.0), Tree::all("/", &[]), &never),
            OperationOutcome::Refused { .. }
        ));
    }

    #[test]
    fn logs_are_read_in_their_own_encoding() {
        let utf16: Vec<u8> = [0xFF, 0xFE]
            .into_iter()
            .chain(
                "Exact Audio Copy é"
                    .encode_utf16()
                    .flat_map(u16::to_le_bytes),
            )
            .collect();
        assert_eq!(decode_text(&utf16), "Exact Audio Copy é");
        assert_eq!(decode_text(b"\xEF\xBB\xBFXLD"), "XLD");
        assert_eq!(decode_text(b"caf\xe9 \x80"), "café €");
        let scratch = Scratch::new("scan-text");
        put(&scratch.0, "A/rip.log", &utf16);
        put(&scratch.0, "A/notes.txt", b"not read");
        let (_, found) = run(&scratch.0, &[]);
        let log = found.iter().find(|file| file.path == "A/rip.log").unwrap();
        assert_eq!(log.text.as_deref(), Some("Exact Audio Copy é"));
        assert!(
            found
                .iter()
                .find(|file| file.path == "A/notes.txt")
                .unwrap()
                .text
                .is_none()
        );
    }

    #[test]
    fn long_values_are_cut_at_a_character() {
        let long = "é".repeat(TAG_VALUE_MAX_BYTES);
        let cut = cut(&long);
        assert!(cut.len() <= TAG_VALUE_MAX_BYTES && cut.len() >= TAG_VALUE_MAX_BYTES - 1);
        let mut tags = Tags::default();
        tags.push("album artist", "A\0B");
        tags.push("bad=name", "x");
        tags.push("TITLE", "  ");
        assert_eq!(
            tags.comments,
            [
                VorbisComment::new("ALBUM ARTIST", "A"),
                VorbisComment::new("ALBUM ARTIST", "B")
            ]
        );
    }
}
