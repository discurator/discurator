//! Grouping the files a Scan found that no Holding has into Found albums
//! (GLOSSARY: Found album, Extra files).
//!
//! - **A folder of audio files** is one album, with any **per-disc
//!   subfolders** (`CD1`, `Disc 2`, `disk_3`…) joined to it. When nothing
//!   else with audio is inside it, the album has the folder to itself: every
//!   other file under it (logs, cues, playlists, notes, a `Scans/` folder)
//!   is one of its **Extra files**, and `cover.*`, `folder.*` or `front.*`
//!   (an image, directly in it or a disc folder) is its **cover**.
//! - **Sibling folders** whose tags say they are discs of one album (the
//!   same album and album artist, with different disc numbers) are joined
//!   into one, with the Extra files of each.
//! - **Loose files**, audio directly in a folder that also has albums in
//!   folders of their own (an artist's folder), are grouped by their album
//!   and album artist tags, without Extra files.
//!
//! An album with the folder to itself can keep it as its Holding's folder;
//! the others ([`Group::own_folder`] false) can't, since that folder (or the
//! folders around them) holds other albums too.

use std::collections::{BTreeMap, BTreeSet};

use super::{FoundFile, tags};
use crate::holdings::LibraryFileKind;

/// One album the files make.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group<'a> {
    /// Its folder, or the loose files' folder; "" for the root.
    pub folder: String,
    /// "" for a whole folder; the album tags of loose files otherwise.
    pub album_key: String,
    /// Whether it has `folder` to itself, every file under it its own.
    pub own_folder: bool,
    pub files: Vec<Member<'a>>,
}

/// A file of a [`Group`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member<'a> {
    pub file: &'a FoundFile,
    pub kind: LibraryFileKind,
    /// A track's disc and track numbers, from its tags, its folder or its
    /// name.
    pub disc: Option<i32>,
    pub track: Option<i32>,
}

/// The extensions of audio files: those Discurator tags and those it keeps
/// as they are. The Agent's own list (`scan.rs`) is the same.
pub const AUDIO_EXTENSIONS: &[&str] = &[
    "flac", "mp3", "m4a", "m4b", "mp4", "aac", "ogg", "oga", "opus", "spx", "ape", "wv", "wav",
    "aif", "aiff", "aifc", "mpc", "tta", "wma", "dsf", "dff",
];

const IMAGE_EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "gif", "webp", "bmp"];

/// The lower-case extension of the file named `name`, if it has one.
pub fn extension(name: &str) -> Option<String> {
    let name = name.rsplit('/').next().unwrap_or(name);
    match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() && !extension.is_empty() => {
            Some(extension.to_ascii_lowercase())
        }
        _ => None,
    }
}

/// Whether `file` is audio: in a format the Agent hashes the audio of, or
/// with an audio file's extension.
pub fn is_audio(file: &FoundFile) -> bool {
    file.audio_format.is_some()
        || extension(&file.path).is_some_and(|ext| AUDIO_EXTENSIONS.contains(&ext.as_str()))
}

/// The disc number in a per-disc folder's name (`CD1`, `Disc 2`,
/// `disk_03`, `CD 1 - Bonus`), if it is one.
pub fn disc_folder(name: &str) -> Option<i32> {
    let lower = name.to_lowercase();
    let rest = ["disc", "disk", "cd"]
        .iter()
        .find_map(|prefix| lower.strip_prefix(prefix))?;
    let rest = rest.trim_start_matches([' ', '_', '-', '.', '#']);
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    if digits.is_empty() || digits.len() > 3 {
        return None;
    }
    // `CD1`, `CD 1 - Bonus`, but not `CD1985` or `Discography`.
    match rest[digits.len()..].chars().next() {
        None => {}
        Some(c) if !c.is_alphanumeric() => {}
        _ => return None,
    }
    digits.parse().ok()
}

/// The folder `path` is in ("" for the root) and its name.
fn split(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}

/// The last level of `folder`.
fn name_of(folder: &str) -> &str {
    split(folder).1
}

/// The folder `folder` and every folder inside it, in order: those whose
/// path is `folder`, or starts with it and a `/` (`0` is the character
/// after `/`).
fn subtree<'f, 'a>(
    folders: &'f BTreeMap<String, Folder<'a>>,
    folder: &str,
) -> impl Iterator<Item = (&'f String, &'f Folder<'a>)> {
    let (own, inside) = if folder.is_empty() {
        (None, folders.range::<String, _>(..))
    } else {
        (
            folders.get_key_value(folder),
            folders.range(format!("{folder}/")..format!("{folder}0")),
        )
    };
    own.into_iter().chain(inside)
}

/// A folder of the tree, as the files make it.
#[derive(Default)]
struct Folder<'a> {
    audio: Vec<&'a FoundFile>,
    other: Vec<&'a FoundFile>,
    children: BTreeSet<String>,
}

/// Group `files` (none of them a Holding's) into albums, by folder: see the
/// module docs. Files in no album (non-audio outside any) are left out.
pub fn group(files: &[FoundFile]) -> Vec<Group<'_>> {
    let mut folders: BTreeMap<String, Folder> = BTreeMap::new();
    folders.entry(String::new()).or_default();
    for file in files {
        let (folder, _) = split(&file.path);
        let entry = folders.entry(folder.to_owned()).or_default();
        if is_audio(file) {
            entry.audio.push(file);
        } else {
            entry.other.push(file);
        }
        // Every folder above it, each a child of the next.
        let mut child = folder;
        while !child.is_empty() {
            let (parent, _) = split(child);
            folders
                .entry(parent.to_owned())
                .or_default()
                .children
                .insert(child.to_owned());
            child = parent;
        }
    }
    let has_audio = |folder: &str| subtree(&folders, folder).any(|(_, f)| !f.audio.is_empty());
    let mut groups = Vec::new();
    let mut stack = vec![String::new()];
    while let Some(path) = stack.pop() {
        let folder = &folders[&path];
        let discs: Vec<&String> = folder
            .children
            .iter()
            .filter(|child| {
                disc_folder(name_of(child)).is_some() && !folders[*child].audio.is_empty()
            })
            .collect();
        let others: Vec<&String> = folder
            .children
            .iter()
            .filter(|child| !discs.contains(child) && has_audio(child))
            .collect();
        if folder.audio.is_empty() && discs.is_empty() {
            stack.extend(others.into_iter().rev().cloned());
            continue;
        }
        if others.is_empty() {
            // The whole folder is one album.
            let mut members = Vec::new();
            let mut audio: Vec<(&FoundFile, Option<i32>)> =
                folder.audio.iter().map(|file| (*file, None)).collect();
            for disc in &discs {
                let number = disc_folder(name_of(disc));
                audio.extend(folders[*disc].audio.iter().map(|file| (*file, number)));
            }
            for (file, folder_disc) in audio {
                members.push(track(file, folder_disc));
            }
            let mut other: Vec<&FoundFile> = Vec::new();
            for (sub, f) in subtree(&folders, &path) {
                other.extend(f.other.iter().copied());
                // Audio deeper down than a disc folder (`CD1/Bonus/`), which
                // nothing else claims: part of this album too.
                if *sub != path && !discs.contains(&sub) {
                    members.extend(f.audio.iter().map(|file| track(file, None)));
                }
            }
            add_others(&mut members, &path, &discs, other);
            groups.push(Group {
                folder: path.clone(),
                album_key: String::new(),
                own_folder: true,
                files: members,
            });
        } else {
            // Loose files beside albums: grouped by their tags. A disc
            // folder here goes with the loose files of its album.
            let mut loose: BTreeMap<String, Vec<Member>> = BTreeMap::new();
            for file in &folder.audio {
                loose
                    .entry(tags::album_key(&file.tags))
                    .or_default()
                    .push(track(file, None));
            }
            for disc in &discs {
                let number = disc_folder(name_of(disc));
                for file in &folders[*disc].audio {
                    loose
                        .entry(tags::album_key(&file.tags))
                        .or_default()
                        .push(track(file, number));
                }
            }
            for (album_key, files) in loose {
                groups.push(Group {
                    folder: path.clone(),
                    album_key,
                    own_folder: false,
                    files,
                });
            }
            stack.extend(others.into_iter().rev().cloned());
        }
    }
    join_siblings(groups)
}

/// A track of an album, its disc numbered by its tags or else its disc
/// folder, its number by its tags or else its name.
fn track(file: &FoundFile, folder_disc: Option<i32>) -> Member<'_> {
    let disc = tags::number(&file.tags, &["DISCNUMBER", "DISC"]).or(folder_disc);
    let track = tags::number(&file.tags, &["TRACKNUMBER", "TRACK"]).or_else(|| {
        let name = split(&file.path).1;
        let digits: String = name.chars().take_while(char::is_ascii_digit).collect();
        // `01 - Title`, `1-03 Title` (disc 1, track 3) gives the 1: good
        // enough as a fallback for an untagged file.
        (!digits.is_empty() && digits.len() <= 3)
            .then(|| digits.parse().ok())
            .flatten()
    });
    Member {
        file,
        kind: LibraryFileKind::Track,
        disc,
        track,
    }
}

/// The files of an album's folder that aren't audio: its cover, and its
/// Extra files.
fn add_others<'a>(
    members: &mut Vec<Member<'a>>,
    folder: &str,
    discs: &[&String],
    mut other: Vec<&'a FoundFile>,
) {
    other.sort_by(|a, b| a.path.cmp(&b.path));
    // The cover: by name, directly in the folder or a disc folder,
    // `cover` before `folder` before `front`.
    let cover = ["cover", "folder", "front"].iter().find_map(|wanted| {
        other.iter().position(|file| {
            let (parent, name) = split(&file.path);
            let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
            (parent == folder || discs.iter().any(|disc| parent == disc.as_str()))
                && stem.eq_ignore_ascii_case(wanted)
                && extension(name).is_some_and(|ext| IMAGE_EXTENSIONS.contains(&ext.as_str()))
        })
    });
    for (index, file) in other.into_iter().enumerate() {
        members.push(Member {
            file,
            kind: if Some(index) == cover {
                LibraryFileKind::Cover
            } else {
                LibraryFileKind::Extra
            },
            disc: None,
            track: None,
        });
    }
}

/// Join sibling albums whose tags say they are discs of one: the same
/// album and album artist, every track's disc numbered, one disc each, and
/// no disc in two of them.
fn join_siblings(groups: Vec<Group<'_>>) -> Vec<Group<'_>> {
    let tracks_of = |group: &Group| -> (Option<String>, BTreeSet<i32>, bool) {
        let tracks: Vec<&Member> = group
            .files
            .iter()
            .filter(|member| member.kind == LibraryFileKind::Track)
            .collect();
        (
            tags::album_key_strict(tracks.iter().map(|member| &member.file.tags)),
            tracks.iter().filter_map(|member| member.disc).collect(),
            tracks.iter().all(|member| member.disc.is_some()),
        )
    };
    let mut joined: Vec<Group> = Vec::with_capacity(groups.len());
    // By parent folder and album key, the album to join the others to.
    let mut first: BTreeMap<(String, String), usize> = BTreeMap::new();
    for group in groups {
        let (key, discs, numbered) = tracks_of(&group);
        let key = match key {
            Some(key)
                if group.own_folder && !group.folder.is_empty() && numbered && discs.len() == 1 =>
            {
                (split(&group.folder).0.to_owned(), key)
            }
            _ => {
                joined.push(group);
                continue;
            }
        };
        if let Some(&index) = first.get(&key) {
            let (_, theirs, _) = tracks_of(&joined[index]);
            if theirs.is_disjoint(&discs) {
                let into = &mut joined[index];
                into.own_folder = false;
                into.files.extend(group.files);
                continue;
            }
        } else {
            first.insert(key, joined.len());
        }
        joined.push(group);
    }
    joined
}

#[cfg(test)]
mod tests {
    use discurator_protocol::VorbisComment;

    use super::*;

    fn file(path: &str, tags: &[(&str, &str)]) -> FoundFile {
        FoundFile {
            path: path.to_owned(),
            size: 1,
            sha256: "0".repeat(64),
            audio_sha256: None,
            audio_format: None,
            tags: tags
                .iter()
                .map(|(name, value)| VorbisComment::new(*name, *value))
                .collect(),
            audio: None,
            text: None,
        }
    }

    /// A group as its folder, album key, whether it has the folder to
    /// itself, and its files' paths and kinds, by path.
    type Summary<'a> = (String, String, bool, Vec<(&'a str, LibraryFileKind)>);

    fn summary<'a>(groups: &'a [Group<'a>]) -> Vec<Summary<'a>> {
        groups
            .iter()
            .map(|group| {
                let mut files: Vec<(&str, LibraryFileKind)> = group
                    .files
                    .iter()
                    .map(|member| (member.file.path.as_str(), member.kind))
                    .collect();
                files.sort_by_key(|(path, _)| *path);
                (
                    group.folder.clone(),
                    group.album_key.clone(),
                    group.own_folder,
                    files,
                )
            })
            .collect()
    }

    use LibraryFileKind::{Cover, Extra, Track};

    #[test]
    fn a_folder_with_disc_subfolders_and_extras_is_one_album() {
        let files = vec![
            file("A/Album/CD1/01.flac", &[]),
            file("A/Album/CD1/rip.log", &[]),
            file("A/Album/CD2/01.flac", &[]),
            file("A/Album/cover.jpg", &[]),
            file("A/Album/folder.jpg", &[]),
            file("A/Album/Scans/booklet.png", &[]),
            file("A/Album/album.cue", &[]),
            file("README.txt", &[]),
        ];
        let groups = group(&files);
        assert_eq!(
            summary(&groups),
            [(
                "A/Album".to_owned(),
                String::new(),
                true,
                vec![
                    ("A/Album/CD1/01.flac", Track),
                    ("A/Album/CD1/rip.log", Extra),
                    ("A/Album/CD2/01.flac", Track),
                    ("A/Album/Scans/booklet.png", Extra),
                    ("A/Album/album.cue", Extra),
                    ("A/Album/cover.jpg", Cover),
                    ("A/Album/folder.jpg", Extra),
                ]
            )]
        );
        let discs: Vec<Option<i32>> = groups[0]
            .files
            .iter()
            .filter(|m| m.kind == Track)
            .map(|m| m.disc)
            .collect();
        assert_eq!(discs, [Some(1), Some(2)]);
    }

    #[test]
    fn loose_files_beside_albums_are_grouped_by_their_tags() {
        let files = vec![
            file("A/01 One.mp3", &[("ALBUM", "Single"), ("ARTIST", "A")]),
            file("A/02 Two.mp3", &[("ALBUM", "Single"), ("ARTIST", "A")]),
            file("A/x.mp3", &[("ALBUM", "Other"), ("ARTIST", "A")]),
            file("A/artist.jpg", &[]),
            file("A/Album/01.flac", &[]),
        ];
        let groups = group(&files);
        let summary = summary(&groups);
        assert_eq!(summary.len(), 3);
        assert_eq!(summary[0].0, "A");
        assert!(!summary[0].2 && !summary[1].2);
        assert_eq!(summary[0].3, [("A/x.mp3", Track)]);
        assert_eq!(
            summary[1].3,
            [("A/01 One.mp3", Track), ("A/02 Two.mp3", Track)]
        );
        assert_eq!(
            summary[2],
            (
                "A/Album".to_owned(),
                String::new(),
                true,
                vec![("A/Album/01.flac", Track)]
            )
        );
        assert_ne!(groups[0].album_key, groups[1].album_key);
        assert!(!groups[0].album_key.is_empty());
    }

    #[test]
    fn sibling_discs_of_one_album_are_joined() {
        let tags =
            |disc: &'static str| vec![("ALBUM", "Set"), ("ALBUMARTIST", "A"), ("DISCNUMBER", disc)];
        let files = vec![
            file("A/Set (Disc 1)/01.flac", &tags("1")),
            file("A/Set (Disc 1)/set.log", &[]),
            file("A/Set (Disc 2)/01.flac", &tags("2/2")),
            file(
                "A/Other/01.flac",
                &[("ALBUM", "Other"), ("DISCNUMBER", "1")],
            ),
        ];
        let groups = group(&files);
        let summary = summary(&groups);
        assert_eq!(summary.len(), 2, "{summary:?}");
        let set = summary.iter().find(|g| g.0 == "A/Set (Disc 1)").unwrap();
        assert!(!set.2, "two folders: neither is the album's own");
        assert_eq!(
            set.3,
            [
                ("A/Set (Disc 1)/01.flac", Track),
                ("A/Set (Disc 1)/set.log", Extra),
                ("A/Set (Disc 2)/01.flac", Track)
            ]
        );
    }

    #[test]
    fn discs_of_different_albums_or_without_numbers_stay_apart() {
        let files = vec![
            file("A/X/01.flac", &[("ALBUM", "Set"), ("ALBUMARTIST", "A")]),
            file("A/Y/01.flac", &[("ALBUM", "Set"), ("ALBUMARTIST", "A")]),
            file(
                "A/Z/01.flac",
                &[("ALBUM", "Set"), ("ALBUMARTIST", "B"), ("DISCNUMBER", "2")],
            ),
        ];
        assert_eq!(group(&files).len(), 3);
    }

    #[test]
    fn disc_folders_are_told_apart_from_other_names() {
        assert_eq!(disc_folder("CD1"), Some(1));
        assert_eq!(disc_folder("cd 2"), Some(2));
        assert_eq!(disc_folder("Disc 3 - Bonus"), Some(3));
        assert_eq!(disc_folder("disk_04"), Some(4));
        assert_eq!(disc_folder("Discography"), None);
        assert_eq!(disc_folder("CD1985"), None);
        assert_eq!(disc_folder("CDs"), None);
        assert_eq!(disc_folder("Album"), None);
    }

    #[test]
    fn audio_in_the_root_is_an_album_of_the_root() {
        let files = vec![file("01.flac", &[]), file("notes.txt", &[])];
        let groups = group(&files);
        assert_eq!(
            summary(&groups),
            [(
                String::new(),
                String::new(),
                true,
                vec![("01.flac", Track), ("notes.txt", Extra)]
            )]
        );
    }
}
