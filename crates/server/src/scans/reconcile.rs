//! Reconciling what the server knows of a library with what a Scan found,
//! as a plan of changes to the rows (worked out here, without the
//! database, so it can be tested on its own):
//!
//! - **A known file at its path** is checked as a verify checks it: intact,
//!   changed (other bytes, the same audio), or its audio changed. Its row
//!   keeps its hashes: a check reports, it doesn't choose.
//! - **A known file not at its path** is looked for elsewhere among the
//!   files no row has: one with the same SHA-256 is it, moved; failing that,
//!   one in the same format with the same audio hash is it, moved and
//!   retagged. Its row moves there. Otherwise it is missing.
//! - **A Holding none of whose files was found** is forgotten, unless a job
//!   on it hasn't ended, or its folder still has files in it (which would be
//!   freed for another Holding with them still there, #225): then it is
//!   kept, and reported.
//! - **A Holding whose files all moved** under one new folder takes that
//!   folder, if no other Holding's is it, or inside or around it.
//! - Files under the library's Excluded paths are neither looked for nor
//!   reported: the Scan didn't look there.
//!
//! What is left (files no Holding has, outside every Holding's folder) is
//! for [`super::grouping`].

use std::collections::{BTreeMap, HashMap, HashSet};

use discurator_protocol::Excluded;

use super::FoundFile;
use crate::holdings::{FileVerification, LibraryFileKind};

/// A file the server knows, of a Holding.
#[derive(Debug, Clone)]
pub struct KnownFile {
    pub id: i64,
    pub holding_id: i64,
    pub path: String,
    pub kind: LibraryFileKind,
    pub sha256: String,
    pub audio_sha256: Option<String>,
    pub audio_format: Option<String>,
}

/// A Holding of the library.
#[derive(Debug, Clone)]
pub struct KnownHolding {
    pub id: i64,
    pub release_id: i64,
    pub folder: String,
    /// A job on its files hasn't ended.
    pub pending: bool,
}

/// What to change.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Plan {
    /// Each known file found where it was, or moved: what checking it found.
    pub checked: Vec<(i64, FileVerification)>,
    /// Each known file found elsewhere: its new path.
    pub moved: Vec<(i64, String)>,
    /// Each known file not found.
    pub missing: Vec<i64>,
    /// The Holdings to forget.
    pub forgotten: Vec<i64>,
    /// Holdings whose files all moved under one new folder: it.
    pub refoldered: Vec<(i64, String)>,
    pub changes: Vec<Change>,
    /// The paths of the files no row has that are outside every Holding's
    /// folder, for grouping into Found albums.
    pub unknown: Vec<String>,
    /// How many files no row has are inside a Holding's folder: left as
    /// they are.
    pub left_alone: u64,
}

/// One change for the Scan's results.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub kind: ChangeKind,
    pub holding_id: Option<i64>,
    pub release_id: Option<i64>,
    pub path: Option<String>,
    pub from_path: Option<String>,
    pub message: String,
}

#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    serde::Serialize,
    serde::Deserialize,
    sqlx::Type,
    utoipa::ToSchema,
)]
#[sqlx(type_name = "scan_change_kind", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    /// A Holding whose files were all gone, forgotten.
    Forgotten,
    /// A file found elsewhere by its hash.
    Moved,
    /// A file whose content isn't what the server knew.
    Changed,
    /// A file of a Holding that wasn't found.
    Missing,
    /// A new Found album, or one whose files changed.
    Found,
    /// A Found album whose files are gone.
    Gone,
}

/// Work out the plan; see the module docs.
pub fn plan(
    known: &[KnownFile],
    holdings: &[KnownHolding],
    found: &[FoundFile],
    excluded: &Excluded,
) -> Plan {
    let mut plan = Plan::default();
    let by_path: HashMap<&str, &FoundFile> = found
        .iter()
        .map(|file| (file.path.as_str(), file))
        .collect();
    let known_paths: HashSet<&str> = known.iter().map(|file| file.path.as_str()).collect();
    // The files no row has, by hash, for recognising moved ones; in path
    // order, so the first is taken.
    let mut by_sha: BTreeMap<&str, Vec<&FoundFile>> = BTreeMap::new();
    let mut by_audio: BTreeMap<(&str, &str), Vec<&FoundFile>> = BTreeMap::new();
    let mut sorted: Vec<&FoundFile> = found
        .iter()
        .filter(|file| !known_paths.contains(file.path.as_str()))
        .collect();
    sorted.sort_by(|a, b| a.path.cmp(&b.path));
    for file in &sorted {
        by_sha.entry(&file.sha256).or_default().push(file);
        if let (Some(audio), Some(format)) = (&file.audio_sha256, &file.audio_format) {
            by_audio.entry((format, audio)).or_default().push(file);
        }
    }
    let mut claimed: HashSet<&str> = HashSet::new();
    let release_of: HashMap<i64, i64> = holdings.iter().map(|h| (h.id, h.release_id)).collect();
    let change = |kind, file: &KnownFile, path: Option<&str>, message: String| Change {
        kind,
        holding_id: Some(file.holding_id),
        release_id: release_of.get(&file.holding_id).copied(),
        path: path.map(str::to_owned).or_else(|| Some(file.path.clone())),
        from_path: path.map(|_| file.path.clone()),
        message,
    };
    // Where each Holding's files were found.
    let mut found_of: HashMap<i64, Vec<String>> = HashMap::new();
    let mut stayed: HashSet<i64> = HashSet::new();
    let mut not_found: Vec<&KnownFile> = Vec::new();
    for file in known {
        if excluded.excludes(&file.path) {
            continue;
        }
        match by_path.get(file.path.as_str()) {
            Some(there) => {
                let verification = verify(file, there);
                plan.checked.push((file.id, verification));
                if let Some(what) = changed(verification) {
                    plan.changes.push(change(
                        ChangeKind::Changed,
                        file,
                        None,
                        format!("{}: {what}", file.path),
                    ));
                }
                found_of
                    .entry(file.holding_id)
                    .or_default()
                    .push(file.path.clone());
                stayed.insert(file.holding_id);
            }
            None => not_found.push(file),
        }
    }
    for file in not_found {
        let moved = take(by_sha.get_mut(file.sha256.as_str()), &claimed, &file.path)
            .map(|there| (there, FileVerification::Intact))
            .or_else(|| {
                let key = (file.audio_format.as_deref()?, file.audio_sha256.as_deref()?);
                take(by_audio.get_mut(&key), &claimed, &file.path)
                    .map(|there| (there, FileVerification::Changed))
            });
        match moved {
            Some((there, verification)) => {
                claimed.insert(&there.path);
                plan.moved.push((file.id, there.path.clone()));
                plan.checked.push((file.id, verification));
                plan.changes.push(change(
                    ChangeKind::Moved,
                    file,
                    Some(&there.path),
                    format!(
                        "{} moved to {}{}",
                        file.path,
                        there.path,
                        match verification {
                            FileVerification::Intact => "",
                            _ => ", and changed outside Discurator (its audio is the same)",
                        }
                    ),
                ));
                found_of
                    .entry(file.holding_id)
                    .or_default()
                    .push(there.path.clone());
            }
            None => {
                plan.missing.push(file.id);
            }
        }
    }
    // The files no row has, now that the moved ones are claimed.
    let unclaimed: Vec<&FoundFile> = sorted
        .into_iter()
        .filter(|file| !claimed.contains(file.path.as_str()))
        .collect();
    let mut folders: HashMap<i64, String> =
        holdings.iter().map(|h| (h.id, h.folder.clone())).collect();
    for holding in holdings {
        let files: Vec<&KnownFile> = known
            .iter()
            .filter(|file| file.holding_id == holding.id && !excluded.excludes(&file.path))
            .collect();
        if files.is_empty() {
            continue;
        }
        let missing: Vec<&&KnownFile> = files
            .iter()
            .filter(|file| plan.missing.contains(&file.id))
            .collect();
        let found_here = found_of.get(&holding.id).map_or(0, Vec::len);
        let label = format!("Holding {} ({})", holding.id, holding.folder);
        if found_here == 0 {
            let in_folder = unclaimed
                .iter()
                .filter(|file| inside(&file.path, &holding.folder))
                .count();
            let kept = if holding.pending {
                Some("a Job on its files hasn't ended".to_owned())
            } else if in_folder > 0 {
                Some(format!(
                    "its folder still has {in_folder} other file{} in it",
                    if in_folder == 1 { "" } else { "s" }
                ))
            } else {
                None
            };
            match kept {
                Some(why) => plan.changes.push(Change {
                    kind: ChangeKind::Missing,
                    holding_id: Some(holding.id),
                    release_id: Some(holding.release_id),
                    path: Some(holding.folder.clone()),
                    from_path: None,
                    message: format!(
                        "{label}: none of its {} files is there, but it is kept: {why}",
                        files.len()
                    ),
                }),
                None => {
                    plan.forgotten.push(holding.id);
                    folders.remove(&holding.id);
                    // Its files go with it: they aren't missing, they're
                    // forgotten.
                    plan.missing
                        .retain(|id| !files.iter().any(|file| file.id == *id));
                    plan.changes.push(Change {
                        kind: ChangeKind::Forgotten,
                        holding_id: Some(holding.id),
                        release_id: Some(holding.release_id),
                        path: Some(holding.folder.clone()),
                        from_path: None,
                        message: format!(
                            "{label} forgotten: none of its {} files is there any more",
                            files.len()
                        ),
                    });
                }
            }
            continue;
        }
        for file in missing {
            plan.changes.push(change(
                ChangeKind::Missing,
                file,
                None,
                format!("{}: missing", file.path),
            ));
        }
        // Every file moved, and none stayed: the folder may have moved too.
        if !stayed.contains(&holding.id)
            && files.len() == found_here
            && let Some(paths) = found_of.get(&holding.id)
            && let Some(folder) = common_folder(paths)
            && folder != holding.folder
            && !folders
                .iter()
                .any(|(id, other)| *id != holding.id && overlaps(other, &folder))
        {
            plan.changes.push(Change {
                kind: ChangeKind::Moved,
                holding_id: Some(holding.id),
                release_id: Some(holding.release_id),
                path: Some(folder.clone()),
                from_path: Some(holding.folder.clone()),
                message: format!("{label} moved to {folder}"),
            });
            folders.insert(holding.id, folder.clone());
            plan.refoldered.push((holding.id, folder));
        }
    }
    for file in unclaimed {
        if folders.values().any(|folder| inside(&file.path, folder)) {
            plan.left_alone += 1;
        } else {
            plan.unknown.push(file.path.clone());
        }
    }
    plan
}

/// The file of `list` not claimed yet that is most likely the one that
/// was at `was`, taken out of it: files with the same content (a cover and
/// a booklet scan that are one image) are told apart by how many levels of
/// their paths agree from the end (`cover.jpg`, then `Scans/booklet.png`),
/// then by path.
fn take<'f>(
    list: Option<&mut Vec<&'f FoundFile>>,
    claimed: &HashSet<&str>,
    was: &str,
) -> Option<&'f FoundFile> {
    let list = list?;
    let same_end = |path: &str| {
        path.rsplit('/')
            .zip(was.rsplit('/'))
            .take_while(|(a, b)| a == b)
            .count()
    };
    let index = list
        .iter()
        .enumerate()
        .filter(|(_, file)| !claimed.contains(file.path.as_str()))
        // The most levels alike; the first in path order among them.
        .max_by(|(a_index, a), (b_index, b)| {
            same_end(&a.path)
                .cmp(&same_end(&b.path))
                .then(b_index.cmp(a_index))
        })
        .map(|(index, _)| index)?;
    Some(list.remove(index))
}

/// What checking `known` against what was found at its path finds.
fn verify(known: &KnownFile, found: &FoundFile) -> FileVerification {
    if found.sha256 == known.sha256 {
        return FileVerification::Intact;
    }
    match &known.audio_sha256 {
        None => FileVerification::Changed,
        Some(audio) if found.audio_sha256.as_ref() == Some(audio) => FileVerification::Changed,
        Some(_) => FileVerification::AudioChanged,
    }
}

/// How a check that isn't intact reads.
fn changed(verification: FileVerification) -> Option<&'static str> {
    match verification {
        FileVerification::Intact => None,
        FileVerification::Changed => Some("changed outside Discurator (its audio is the same)"),
        FileVerification::AudioChanged => Some("its audio isn't what it was"),
        FileVerification::Missing => Some("missing"),
    }
}

/// Whether `path` is inside `folder`, ignoring ASCII case. Compared as
/// bytes: the folder's length can fall inside one of the path's characters
/// (`’` is three bytes), where a `str` can't be cut (#563).
fn inside(path: &str, folder: &str) -> bool {
    let (path, folder) = (path.as_bytes(), folder.as_bytes());
    path.len() > folder.len()
        && path[..folder.len()].eq_ignore_ascii_case(folder)
        && path[folder.len()] == b'/'
}

/// Whether two folders are one, or one is inside the other, ignoring case.
pub fn overlaps(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b) || inside(a, b) || inside(b, a)
}

/// The deepest folder every one of `paths` is in, if it isn't the root. A
/// folder of one album's disc folders (`CD1`, `CD2`) is that album's.
fn common_folder(paths: &[String]) -> Option<String> {
    let parents: Vec<&str> = paths
        .iter()
        .map(|path| path.rsplit_once('/').map_or("", |(folder, _)| folder))
        .collect();
    let first = parents.first()?;
    let mut common: Vec<&str> = first.split('/').collect();
    for parent in &parents[1..] {
        let levels: Vec<&str> = parent.split('/').collect();
        let same = common
            .iter()
            .zip(&levels)
            .take_while(|(a, b)| a == b)
            .count();
        common.truncate(same);
    }
    let folder = common.join("/");
    (!folder.is_empty()).then_some(folder)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sha(n: u8) -> String {
        format!("{n:02x}").repeat(32)
    }

    fn found(path: &str, n: u8) -> FoundFile {
        FoundFile {
            path: path.to_owned(),
            size: 1,
            sha256: sha(n),
            audio_sha256: Some(sha(100 + n)),
            audio_format: Some("flac".to_owned()),
            tags: Vec::new(),
            audio: None,
            text: None,
        }
    }

    fn known(id: i64, holding_id: i64, path: &str, n: u8) -> KnownFile {
        KnownFile {
            id,
            holding_id,
            path: path.to_owned(),
            kind: LibraryFileKind::Track,
            sha256: sha(n),
            audio_sha256: Some(sha(100 + n)),
            audio_format: Some("flac".to_owned()),
        }
    }

    fn holding(id: i64, folder: &str) -> KnownHolding {
        KnownHolding {
            id,
            release_id: id * 10,
            folder: folder.to_owned(),
            pending: false,
        }
    }

    #[test]
    fn files_are_checked_where_they_are_and_found_where_they_moved() {
        let known = [
            known(1, 1, "A/X/01.flac", 1),
            known(2, 1, "A/X/02.flac", 2),
            known(3, 1, "A/X/03.flac", 3),
            known(4, 1, "A/X/04.flac", 4),
        ];
        let mut retagged = found("A/X/02.flac", 9);
        retagged.audio_sha256 = Some(sha(102));
        let mut moved_retagged = found("A/Y/04.flac", 8);
        moved_retagged.audio_sha256 = Some(sha(104));
        let found = [
            found("A/X/01.flac", 1),
            retagged,
            found("A/Z/03.flac", 3),
            moved_retagged,
            found("A/New/01.flac", 7),
            found("A/X/extra.log", 6),
        ];
        let plan = plan(&known, &[holding(1, "A/X")], &found, &Excluded::default());
        assert_eq!(
            plan.checked,
            [
                (1, FileVerification::Intact),
                (2, FileVerification::Changed),
                (3, FileVerification::Intact),
                (4, FileVerification::Changed),
            ]
        );
        assert_eq!(
            plan.moved,
            [(3, "A/Z/03.flac".to_owned()), (4, "A/Y/04.flac".to_owned())]
        );
        assert!(plan.missing.is_empty() && plan.forgotten.is_empty());
        assert!(plan.refoldered.is_empty(), "some files stayed");
        assert_eq!(plan.unknown, ["A/New/01.flac"]);
        assert_eq!(plan.left_alone, 1, "the log in the Holding's folder");
        let kinds: Vec<ChangeKind> = plan.changes.iter().map(|c| c.kind).collect();
        assert_eq!(
            kinds,
            [ChangeKind::Changed, ChangeKind::Moved, ChangeKind::Moved]
        );
    }

    #[test]
    fn a_holding_whose_files_are_all_gone_is_forgotten_unless_its_folder_has_files() {
        let known = [
            known(1, 1, "A/X/01.flac", 1),
            known(2, 2, "A/Y/01.flac", 2),
            known(3, 3, "A/Z/01.flac", 3),
            known(4, 4, "B/W/01.flac", 4),
            known(5, 4, "B/W/02.flac", 5),
        ];
        let mut pending = holding(3, "A/Z");
        pending.pending = true;
        let holdings = [
            holding(1, "A/X"),
            holding(2, "A/Y"),
            pending,
            holding(4, "B/W"),
        ];
        let found = [found("A/Y/notes.txt", 9), found("B/W/01.flac", 4)];
        let plan = plan(&known, &holdings, &found, &Excluded::default());
        assert_eq!(plan.forgotten, [1]);
        assert_eq!(
            plan.missing,
            [2, 3, 5],
            "kept Holdings' files, and the one gone from 4"
        );
        let messages: Vec<&str> = plan.changes.iter().map(|c| c.message.as_str()).collect();
        assert!(
            messages
                .iter()
                .any(|m| m.starts_with("Holding 1 (A/X) forgotten")),
            "{messages:?}"
        );
        assert!(
            messages
                .iter()
                .any(|m| m.contains("its folder still has 1 other file")),
            "{messages:?}"
        );
        assert!(
            messages
                .iter()
                .any(|m| m.contains("a Job on its files hasn't ended")),
            "{messages:?}"
        );
        assert!(messages.contains(&"B/W/02.flac: missing"));
    }

    #[test]
    fn a_holding_whose_files_all_moved_takes_their_folder() {
        let known = [
            known(1, 1, "Old/Album/CD1/01.flac", 1),
            known(2, 1, "Old/Album/CD2/01.flac", 2),
            known(3, 2, "Taken/01.flac", 3),
        ];
        let found = [
            found("New/Album/CD1/01.flac", 1),
            found("New/Album/CD2/01.flac", 2),
            found("Other/Taken/01.flac", 3),
        ];
        let holdings = [
            holding(1, "Old/Album"),
            holding(2, "Taken"),
            holding(3, "Other"),
        ];
        let plan = plan(&known, &holdings, &found, &Excluded::default());
        assert_eq!(plan.refoldered, [(1, "New/Album".to_owned())]);
        assert_eq!(plan.moved.len(), 3);
    }

    #[test]
    fn files_with_one_content_moved_together_keep_their_names() {
        let known = [
            known(1, 1, "A/X/cover.jpg", 5),
            known(2, 1, "A/X/Scans/booklet.png", 5),
        ];
        let found = [found("B/X/Scans/booklet.png", 5), found("B/X/cover.jpg", 5)];
        let plan = plan(&known, &[holding(1, "A/X")], &found, &Excluded::default());
        assert_eq!(
            plan.moved,
            [
                (1, "B/X/cover.jpg".to_owned()),
                (2, "B/X/Scans/booklet.png".to_owned())
            ]
        );
    }

    #[test]
    fn excluded_files_are_neither_looked_for_nor_grouped() {
        let known = [known(1, 1, "Audiobooks/X/01.flac", 1)];
        let found = [found("Elsewhere/01.flac", 1)];
        let excluded = Excluded::parse(&["Audiobooks".to_owned()]).unwrap();
        let plan = plan(&known, &[holding(1, "Audiobooks/X")], &found, &excluded);
        assert!(plan.moved.is_empty() && plan.forgotten.is_empty() && plan.changes.is_empty());
        assert_eq!(plan.unknown, ["Elsewhere/01.flac"]);
    }

    #[test]
    fn folders_overlap_ignoring_case() {
        assert!(overlaps("A/B", "a/b"));
        assert!(overlaps("A", "A/B"));
        assert!(!overlaps("A/B", "A/BC"));
        assert_eq!(
            common_folder(&["A/B/1".into(), "A/B/C/2".into()]).as_deref(),
            Some("A/B")
        );
        assert_eq!(common_folder(&["1".into()]), None);
    }

    /// A folder's length in bytes can fall inside a character of the
    /// other path (`’` is three bytes), which isn't a place to cut it.
    #[test]
    fn folders_with_characters_of_several_bytes_overlap_without_a_panic() {
        // "A’b" is A, then ’ at bytes 1..4: a cut at 2 or 3 is inside it.
        assert!(!inside("A’b/01.flac", "Ab"));
        assert!(!inside("A’b/01.flac", "Abc"));
        assert!(!overlaps("A’b", "Ab"));
        assert!(!overlaps("Ab", "A’b"));
        assert!(!overlaps("Café/1", "Cafe"));
        assert!(!overlaps("Cafe", "Cafés"));
        // Alike, and inside, as before, whatever the characters.
        assert!(inside("Don’t/01.flac", "Don’t"));
        assert!(inside("DON’T/CD1/01.flac", "don’t"));
        assert!(overlaps("Café", "café/CD1"));
        assert!(!inside("Don’tX/01.flac", "Don’t"));
    }

    /// A Scan of a tree with such names reconciles, as a real library's
    /// does: the Holding keeps its files and the other folder's are unknown.
    #[test]
    fn a_tree_with_characters_of_several_bytes_reconciles() {
        let known = [known(1, 1, "Ab/01.flac", 1)];
        let found = [found("Ab/01.flac", 1), found("A’b/01.flac", 2)];
        let plan = plan(
            &known,
            &[holding(1, "Ab")],
            &found,
            &Excluded::parse(&[]).unwrap(),
        );
        assert!(plan.moved.is_empty() && plan.forgotten.is_empty() && plan.changes.is_empty());
        assert_eq!(plan.unknown, ["A’b/01.flac"]);
    }
}
