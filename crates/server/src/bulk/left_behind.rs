//! What a job that moves a Holding's folder leaves behind (#503, ADR 0010):
//! the files in the folder that aren't the Holding's (ones a Scan ignored,
//! ones added since, ones another tool put there), as a `survey` of the
//! folder found them.
//!
//! [`plan`] is pure: given the Holding's own moves, what stays, what the
//! survey found and the job's [`LeftBehindChoice`], it gives the steps and
//! a [`LeftBehind`] for each file it doesn't move with the Holding's own:
//!
//! - **leave** (the default): nothing is done to it, and the folder it is
//!   in stays, holding only it;
//! - **bring**: it moves to the same place under the new folder, and
//!   becomes one of the Holding's Extra files (`holdings::files::moved`);
//! - **trash**: it goes to the library's trash.
//!
//! Only what the survey found and named is ever touched, each with the
//! hash it was found with, so a file that changed since is refused, not
//! moved. Links and anything that isn't a file are always left. Each folder
//! the moves leave is removed with `rmdir` right after the last file goes
//! from it ([`clearing`]), which the Agent keeps (and says what is still in
//! it) if it isn't empty: a folder goes only once it is empty.

use std::collections::{BTreeSet, HashMap, HashSet};

use discurator_protocol::{EntryKind, FileHashes};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::jobs::planner::PlanStep;

/// What a job that moves a Holding's folder does with the files in it that
/// aren't the Holding's.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema, sqlx::Type,
)]
#[sqlx(type_name = "left_behind_choice", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum LeftBehindChoice {
    /// Leave them where they are: their folder stays, holding only them.
    #[default]
    Leave,
    /// Bring them along to the same place under the new folder, as the
    /// Holding's Extra files.
    Bring,
    /// Move them to the library's trash, under its retention.
    Trash,
}

/// What happens to one file left behind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Fate {
    /// It stays where it is.
    Left,
    /// It moves with the Holding (`to`).
    Brought,
    /// It goes to the library's trash.
    Trashed,
}

/// One file in a Holding's folder that isn't the Holding's, and what the
/// plan does with it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct LeftBehind {
    /// Relative to the library's root.
    pub path: String,
    pub kind: SurveyedKind,
    /// In bytes, for a file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    pub fate: Fate,
    /// Where it goes, when it is brought along.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    /// Why it is left although the choice was to bring or trash it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    /// Its SHA-256 as the survey found it, for a file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}

/// What a survey found at a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SurveyedKind {
    File,
    /// A symbolic link: always left, never followed.
    Link,
    /// Anything else that isn't a folder.
    Other,
}

impl From<EntryKind> for SurveyedKind {
    fn from(kind: EntryKind) -> Self {
        match kind {
            EntryKind::File => Self::File,
            EntryKind::Link => Self::Link,
            EntryKind::Other | EntryKind::Unknown => Self::Other,
        }
    }
}

/// What a survey found, relative to the library's root.
#[derive(Debug, Clone)]
pub struct Found {
    pub path: String,
    pub kind: EntryKind,
    pub hashes: Option<FileHashes>,
}

/// One of the Holding's own files that moves.
#[derive(Debug, Clone)]
pub struct OwnMove {
    pub from: String,
    pub to: String,
    pub sha256: discurator_protocol::Sha256,
}

/// The hidden folder in a library's root where a rename puts files whose
/// paths change only in case, on their way.
pub const RENAMING_FOLDER: &str = ".discurator-renaming";

/// The steps that move a Holding from `old_folder` to `new_folder`: its own
/// `moves` first, then what the choice does with each file the survey
/// `found` under a folder they leave, with an `rmdir` of each folder left
/// as soon as it is empty of them ([`clearing`]). `staying` are the
/// Holding's files that don't move. Also what is left behind, and what
/// becomes of it.
///
/// A move whose path changes only in case goes through `temporary` (a
/// folder of its own under [`RENAMING_FOLDER`]): there first, and from
/// there to its place once the folders it left are removed, so that a
/// filesystem that ignores case (macOS, exFAT, a Windows share) renames
/// the file and its folders too, rather than finding them there already.
/// An empty `temporary` moves them directly.
pub fn plan(
    old_folder: &str,
    new_folder: &str,
    moves: &[OwnMove],
    staying: &[&str],
    found: &[Found],
    choice: LeftBehindChoice,
    temporary: &str,
) -> (Vec<PlanStep>, Vec<LeftBehind>) {
    let case_only = |step: &OwnMove| {
        !temporary.is_empty()
            && step.from != step.to
            && step.from.to_lowercase() == step.to.to_lowercase()
    };
    let reached_by_own: BTreeSet<&str> = moves
        .iter()
        .flat_map(|step| ancestors(&step.to))
        .chain(staying.iter().flat_map(|path| ancestors(path)))
        .collect();
    // The folders the Holding's own files leave: what is found in them,
    // and below them, is left behind.
    let left_by_own: BTreeSet<&str> = moves
        .iter()
        .flat_map(|step| ancestors(&step.from))
        .filter(|folder| !reached_by_own.contains(folder))
        .collect();
    let mut taken: HashSet<String> = moves
        .iter()
        .map(|step| step.to.to_lowercase())
        .chain(staying.iter().map(|path| path.to_lowercase()))
        .collect();

    let mut steps: Vec<PlanStep> = moves
        .iter()
        .map(|step| PlanStep::Move {
            from: step.from.clone(),
            to: if case_only(step) {
                format!("{temporary}/{}", step.to)
            } else {
                step.to.clone()
            },
            sha256: Some(step.sha256),
        })
        .collect();
    let mut left_from: BTreeSet<&str> = left_by_own.clone();
    let mut reached: BTreeSet<&str> = reached_by_own.clone();
    let mut brought_to: Vec<String> = Vec::new();
    let mut listed = Vec::new();
    for file in found {
        if !ancestors(&file.path).any(|folder| left_by_own.contains(folder)) {
            continue;
        }
        let mut entry = LeftBehind {
            path: file.path.clone(),
            kind: file.kind.into(),
            size: file.hashes.as_ref().map(|hashes| hashes.size),
            fate: Fate::Left,
            to: None,
            why: None,
            sha256: file.hashes.as_ref().map(|hashes| hashes.sha256.to_string()),
        };
        let readable = match (&file.kind, &file.hashes) {
            (EntryKind::File, Some(hashes)) => Some(hashes.sha256),
            (EntryKind::File, None) => {
                entry.why = Some("it couldn't be read".to_owned());
                None
            }
            _ => {
                entry.why = Some("it isn't a file".to_owned());
                None
            }
        };
        match (choice, readable) {
            (LeftBehindChoice::Leave, _) => entry.why = None,
            (_, None) => {}
            (LeftBehindChoice::Bring, Some(sha256)) => {
                let to = match file.path.strip_prefix(old_folder) {
                    Some(rest) if rest.starts_with('/') => format!("{new_folder}{rest}"),
                    _ => file.path.clone(),
                };
                if to == file.path {
                    entry.why = Some("it is where it would be brought".to_owned());
                } else if !taken.insert(to.to_lowercase()) {
                    entry.why = Some(format!("the Holding has a file at {to}"));
                } else {
                    steps.push(PlanStep::Move {
                        from: file.path.clone(),
                        to: to.clone(),
                        sha256: Some(sha256),
                    });
                    entry.fate = Fate::Brought;
                    entry.to = Some(to.clone());
                    brought_to.push(to);
                }
            }
            (LeftBehindChoice::Trash, Some(sha256)) => {
                steps.push(PlanStep::Trash {
                    path: file.path.clone(),
                    sha256: Some(sha256),
                });
                entry.fate = Fate::Trashed;
            }
        }
        if entry.fate != Fate::Left {
            left_from.extend(ancestors(&file.path));
        }
        listed.push(entry);
    }
    reached.extend(brought_to.iter().flat_map(|to| ancestors(to)));
    // None the files go into.
    let mut steps = clearing(steps, left_from.difference(&reached).copied());
    // The files whose paths change only in case, to their places now that
    // the folders they left are gone; then the temporary folders.
    let mut passing = BTreeSet::new();
    let mut returning = Vec::new();
    for step in moves.iter().filter(|step| case_only(step)) {
        let via = format!("{temporary}/{}", step.to);
        passing.extend(ancestors(&via).map(str::to_owned));
        returning.push(PlanStep::Move {
            from: via,
            to: step.to.clone(),
            sha256: None,
        });
    }
    steps.extend(clearing(returning, passing.iter().map(String::as_str)));
    (steps, listed)
}

/// `steps` with an `rmdir` of each of the folders `emptied`, right after the
/// last step that takes a file from it or from a folder in it (at the end,
/// for one no step does), deepest first.
///
/// Not all at the end: a job stopped part way would leave the folders it had
/// emptied by then, and planning the rest again wouldn't find them, since no
/// file of the Holding's is in them any more (#1243). The Agent doesn't stop
/// between a step and the `rmdir`s after it.
pub fn clearing<'a>(
    steps: Vec<PlanStep>,
    emptied: impl IntoIterator<Item = &'a str>,
) -> Vec<PlanStep> {
    let mut last: HashMap<&str, usize> = HashMap::new();
    for (index, step) in steps.iter().enumerate() {
        if let PlanStep::Move { from: path, .. } | PlanStep::Trash { path, .. } = step {
            last.extend(ancestors(path).map(|folder| (folder, index)));
        }
    }
    let end = steps.len().saturating_sub(1);
    let mut after: Vec<(usize, &str)> = emptied
        .into_iter()
        .map(|folder| (last.get(folder).copied().unwrap_or(end), folder))
        .collect();
    // A folder is empty of the ones inside it by then.
    after.sort_by_key(|(index, folder)| (*index, std::cmp::Reverse(folder.matches('/').count())));
    let mut rmdirs = after
        .into_iter()
        .map(|(index, folder)| {
            let path = folder.to_owned();
            (index, PlanStep::Rmdir { path })
        })
        .collect::<Vec<_>>()
        .into_iter()
        .peekable();
    let mut cleared = Vec::with_capacity(steps.len() + rmdirs.len());
    for (index, step) in steps.into_iter().enumerate() {
        cleared.push(step);
        while let Some((_, rmdir)) = rmdirs.next_if(|(after, _)| *after == index) {
            cleared.push(rmdir);
        }
    }
    cleared.extend(rmdirs.map(|(_, rmdir)| rmdir));
    cleared
}

/// Every folder `path` is in, below the library's root: `a/b/c.flac` is in
/// `a/b` and `a`.
pub fn ancestors(path: &str) -> impl Iterator<Item = &str> {
    path.char_indices()
        .filter(|(_, c)| *c == '/')
        .map(move |(at, _)| &path[..at])
}

#[cfg(test)]
mod tests {
    use discurator_protocol::Sha256;

    use super::*;

    fn sha(byte: u8) -> Sha256 {
        Sha256([byte; 32])
    }

    fn file(path: &str, byte: u8) -> Found {
        Found {
            path: path.to_owned(),
            kind: EntryKind::File,
            hashes: Some(FileHashes {
                size: byte as u64,
                sha256: sha(byte),
                audio_sha256: None,
                format: None,
                audio_bytes: None,
            }),
        }
    }

    fn own(from: &str, to: &str) -> OwnMove {
        OwnMove {
            from: from.to_owned(),
            to: to.to_owned(),
            sha256: sha(0),
        }
    }

    /// A Holding renamed from `A/Album` to `A/1999 - Album`, with a log, a
    /// `.DS_Store`, a booklet scan in a subfolder and a link beside its
    /// track, none of them its own.
    fn renamed(choice: LeftBehindChoice) -> (Vec<PlanStep>, Vec<LeftBehind>) {
        let found = vec![
            file("A/Album/.DS_Store", 1),
            Found {
                path: "A/Album/link".to_owned(),
                kind: EntryKind::Link,
                hashes: None,
            },
            file("A/Album/rip.log", 2),
            file("A/Album/scans/back.jpg", 3),
        ];
        plan(
            "A/Album",
            "A/1999 - Album",
            &[own("A/Album/01.flac", "A/1999 - Album/01.flac")],
            &[],
            &found,
            choice,
            "",
        )
    }

    fn rmdirs(steps: &[PlanStep]) -> Vec<&str> {
        steps
            .iter()
            .filter_map(|step| match step {
                PlanStep::Rmdir { path } => Some(path.as_str()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn leaving_them_touches_nothing_but_lists_them_all() {
        let (steps, listed) = renamed(LeftBehindChoice::Leave);
        assert_eq!(steps.len(), 2, "{steps:?}");
        assert_eq!(rmdirs(&steps), ["A/Album"]);
        assert_eq!(listed.len(), 4);
        assert!(
            listed
                .iter()
                .all(|entry| entry.fate == Fate::Left && entry.why.is_none())
        );
    }

    #[test]
    fn bringing_them_moves_each_file_under_the_new_folder_and_leaves_the_link() {
        let (steps, listed) = renamed(LeftBehindChoice::Bring);
        let moves: Vec<(&str, &str)> = steps
            .iter()
            .filter_map(|step| match step {
                PlanStep::Move { from, to, .. } => Some((from.as_str(), to.as_str())),
                _ => None,
            })
            .collect();
        assert_eq!(
            moves,
            [
                ("A/Album/01.flac", "A/1999 - Album/01.flac"),
                ("A/Album/.DS_Store", "A/1999 - Album/.DS_Store"),
                ("A/Album/rip.log", "A/1999 - Album/rip.log"),
                ("A/Album/scans/back.jpg", "A/1999 - Album/scans/back.jpg"),
            ]
        );
        // The subfolder first, then the folder: both empty by then, but for
        // the link, which keeps the folder.
        assert_eq!(rmdirs(&steps), ["A/Album/scans", "A/Album"]);
        let link = listed
            .iter()
            .find(|entry| entry.path == "A/Album/link")
            .unwrap();
        assert_eq!(link.fate, Fate::Left);
        assert_eq!(link.why.as_deref(), Some("it isn't a file"));
        assert_eq!(
            listed
                .iter()
                .filter(|entry| entry.fate == Fate::Brought)
                .count(),
            3
        );
    }

    #[test]
    fn trashing_them_trashes_each_file_by_its_hash() {
        let (steps, listed) = renamed(LeftBehindChoice::Trash);
        let trashed: Vec<&str> = steps
            .iter()
            .filter_map(|step| match step {
                PlanStep::Trash { path, sha256 } => {
                    assert!(sha256.is_some());
                    Some(path.as_str())
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            trashed,
            [
                "A/Album/.DS_Store",
                "A/Album/rip.log",
                "A/Album/scans/back.jpg"
            ]
        );
        assert_eq!(rmdirs(&steps), ["A/Album/scans", "A/Album"]);
        assert_eq!(
            listed
                .iter()
                .filter(|entry| entry.fate == Fate::Trashed)
                .count(),
            3
        );
    }

    #[test]
    fn a_file_is_never_brought_over_one_of_the_holding_s() {
        let (steps, listed) = plan(
            "A/Album",
            "A/New",
            &[own("A/Album/01.flac", "A/New/01.flac")],
            &[],
            &[file("A/Album/01.FLAC", 1)],
            LeftBehindChoice::Bring,
            "",
        );
        assert_eq!(steps.len(), 2);
        assert_eq!(listed[0].fate, Fate::Left);
        assert_eq!(
            listed[0].why.as_deref(),
            Some("the Holding has a file at A/New/01.FLAC")
        );
    }

    /// So that a job stopped after disc 1 leaves no empty folder of it
    /// (#1243).
    #[test]
    fn a_folder_goes_as_soon_as_the_last_file_has_left_it() {
        let (steps, _) = plan(
            "A/Album",
            "A/New",
            &[
                own("A/Album/CD1/01.flac", "A/New/CD1/01.flac"),
                own("A/Album/CD1/02.flac", "A/New/CD1/02.flac"),
                own("A/Album/CD2/01.flac", "A/New/CD2/01.flac"),
            ],
            &[],
            &[],
            LeftBehindChoice::Leave,
            "",
        );
        let order: Vec<&str> = steps
            .iter()
            .map(|step| match step {
                PlanStep::Move { from, .. } => from.as_str(),
                PlanStep::Rmdir { path } => path.as_str(),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(
            order,
            [
                "A/Album/CD1/01.flac",
                "A/Album/CD1/02.flac",
                "A/Album/CD1",
                "A/Album/CD2/01.flac",
                "A/Album/CD2",
                "A/Album",
            ]
        );
        // One no step takes a file from goes at the end.
        let cleared = clearing(steps, ["elsewhere"]);
        assert_eq!(rmdirs(&cleared).last(), Some(&"elsewhere"));
        assert_eq!(rmdirs(&clearing(Vec::new(), ["A/B", "A"])), ["A/B", "A"]);
    }

    #[test]
    fn files_in_a_folder_that_stays_are_not_left_behind() {
        // Only a track's name changes: the folder stays, and so does what
        // else is in it.
        let (steps, listed) = plan(
            "A/Album",
            "A/Album",
            &[own("A/Album/1.flac", "A/Album/01 - One.flac")],
            &[],
            &[file("A/Album/notes.txt", 1)],
            LeftBehindChoice::Trash,
            "",
        );
        assert_eq!(steps.len(), 1);
        assert!(listed.is_empty());
    }

    #[test]
    fn a_folder_one_of_the_holding_s_files_stays_in_is_not_removed() {
        let (steps, _) = plan(
            "A/Album",
            "A/New",
            &[own("A/Album/01.flac", "A/New/01.flac")],
            &["A/Album/gone track.flac"],
            &[],
            LeftBehindChoice::Leave,
            "",
        );
        assert!(rmdirs(&steps).is_empty(), "{steps:?}");
    }

    #[test]
    fn a_path_that_changes_only_in_case_goes_through_a_folder_of_its_own() {
        let (steps, _) = plan(
            "A/album",
            "A/Album",
            &[own("A/album/01 - one.flac", "A/Album/01 - One.flac")],
            &[],
            &[],
            LeftBehindChoice::Leave,
            ".discurator-renaming/7",
        );
        assert_eq!(
            steps,
            [
                PlanStep::Move {
                    from: "A/album/01 - one.flac".to_owned(),
                    to: ".discurator-renaming/7/A/Album/01 - One.flac".to_owned(),
                    sha256: Some(sha(0)),
                },
                PlanStep::Rmdir {
                    path: "A/album".to_owned()
                },
                PlanStep::Move {
                    from: ".discurator-renaming/7/A/Album/01 - One.flac".to_owned(),
                    to: "A/Album/01 - One.flac".to_owned(),
                    sha256: None,
                },
                PlanStep::Rmdir {
                    path: ".discurator-renaming/7/A/Album".to_owned()
                },
                PlanStep::Rmdir {
                    path: ".discurator-renaming/7/A".to_owned()
                },
                PlanStep::Rmdir {
                    path: ".discurator-renaming/7".to_owned()
                },
                PlanStep::Rmdir {
                    path: ".discurator-renaming".to_owned()
                },
            ]
        );
    }
}
