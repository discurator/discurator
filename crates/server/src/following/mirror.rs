//! What a Mirror's jobs do ([`plan`]): a pure function from what differs
//! ([`super::compare`]) to the operations that bring one Holding in step.
//! Which Holding is next, and what became of a job, is [`super::work`]'s.
//!
//! The order keeps every path free by the time it is needed, and is safe to
//! stop at anywhere, since what is left is worked out anew:
//!
//! 1. Files the source hasn't got go to the trash.
//! 2. Files in another one's way, or whose path changes only in case, move
//!    aside, into a folder of the Holding's own under [`RENAMING_FOLDER`]
//!    (so do swapped names, and a filesystem that ignores case renames
//!    folders too).
//! 3. The other files move to their paths, found by hash: nothing the
//!    Mirror has already is copied.
//! 4. Files it lacks are copied, and those with an older version replaced
//!    ([`Operation::PlaceCopy`]). The old one is kept in the trash, unless
//!    only its tags changed (the same audio) or it is the cover: a new Rip
//!    can be undone, and a bulk retag doesn't double the Mirror. A Mirror on
//!    another Agent has these sent by a Transfer instead, once its job has
//!    done the rest (`transfers::follow`), with the same rule ([`kept`]).
//! 5. The folders left empty are removed.

use std::collections::{BTreeSet, HashMap, HashSet};

use discurator_protocol::{Expect, Operation, Replaced, Sha256, jobs::TRASH_FOLDER};

use super::compare::{File, FileChange};
use crate::{
    bulk::left_behind::{RENAMING_FOLDER, ancestors},
    holdings::LibraryFileKind,
};

/// The most files one job is about, so that it never outgrows a job's
/// limits: the rest go in the next.
pub const FILES_MAX: usize = 1_000;

/// Where the plan is carried out.
#[derive(Debug, Clone, Copy)]
pub struct Place<'a> {
    pub root: &'a str,
    /// The source library's root, on the same Agent. `None` for one on
    /// another, whose files this copies nothing of.
    pub source_root: Option<&'a str>,
    /// The Mirror's own Holding, which names the folder files go through.
    pub holding_id: i64,
    /// The folder in the trash the plan's files go to: when it was made.
    pub batch: &'a str,
}

/// An operation on one file, and which file it is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct About {
    /// Its index in [`Plan::operations`].
    pub operation: usize,
    /// Relative to the root: where the file goes, or where one that isn't
    /// wanted is.
    pub path: String,
    /// What is to be there in the end, or to go. For a file that moves and
    /// is replaced after, that is the source's, not its own: a failure is
    /// kept, and looked for, by this ([`super::work`]).
    pub sha256: String,
    /// The source's file, by its row's id, for a copy.
    pub copies: Option<i64>,
}

/// What a job does.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Plan {
    pub operations: Vec<Operation>,
    pub about: Vec<About>,
}

/// A plan being made.
struct Making<'a> {
    place: Place<'a>,
    plan: Plan,
    /// Folders it has made, or found it needs.
    made: HashSet<String>,
}

fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(folder, _)| folder)
}

fn expect(file: &File) -> Result<Expect, String> {
    Sha256::from_hex(&file.sha256)
        .map(Expect::Sha256)
        .ok_or_else(|| format!("{} has no SHA-256 recorded", file.path))
}

fn joined(root: &str, path: &str) -> String {
    format!("{}/{path}", root.trim_end_matches('/'))
}

impl Making<'_> {
    fn at(&self, path: &str) -> String {
        joined(self.place.root, path)
    }

    /// Make the folder `path` goes in, once.
    fn folder_of(&mut self, path: &str) {
        let folder = parent(path);
        if !folder.is_empty() && self.made.insert(folder.to_owned()) {
            let path = self.at(folder);
            self.plan.operations.push(Operation::Mkdir { path });
        }
    }

    /// Add `operation`, which is about `file`: the source's, or one of the
    /// Mirror's own that isn't wanted where it is.
    fn push(&mut self, operation: Operation, file: &File, copies: Option<i64>) {
        self.plan.about.push(About {
            operation: self.plan.operations.len(),
            path: file.path.clone(),
            sha256: file.sha256.clone(),
            copies,
        });
        self.plan.operations.push(operation);
    }

    fn in_trash(&self, path: &str) -> String {
        format!("{TRASH_FOLDER}/{}/{path}", self.place.batch)
    }

    fn trash(&mut self, own: &File) -> Result<(), String> {
        let to = self.in_trash(&own.path);
        self.folder_of(&to);
        let operation = Operation::Trash {
            path: self.at(&own.path),
            to: self.at(&to),
            expect: expect(own)?,
        };
        self.push(operation, own, None);
        Ok(())
    }

    /// Move `own` from `from` to `to`, on its way to be `wanted`.
    fn go(&mut self, own: &File, from: &str, to: &str, wanted: &File) -> Result<(), String> {
        self.folder_of(to);
        let operation = Operation::Move {
            from: self.at(from),
            to: self.at(to),
            expect: expect(own)?,
        };
        self.push(operation, wanted, None);
        Ok(())
    }

    fn copy(&mut self, root: &str, source: &File, replaces: Option<&File>) -> Result<(), String> {
        let replaces = match replaces {
            Some(own) => Some(Replaced {
                expect: expect(own)?,
                keep: if kept(source, own) {
                    let keep = self.in_trash(&source.path);
                    self.folder_of(&keep);
                    Some(self.at(&keep))
                } else {
                    None
                },
            }),
            None => None,
        };
        self.folder_of(&source.path);
        let operation = Operation::PlaceCopy {
            from: joined(root, &source.path),
            to: self.at(&source.path),
            expect: expect(source)?,
            replaces,
        };
        self.push(operation, source, Some(source.id));
        Ok(())
    }

    fn rmdir(&mut self, folder: &str) {
        let path = self.at(folder);
        self.made.remove(folder);
        self.plan.operations.push(Operation::Rmdir { path });
    }
}

/// Whether the version `own` that `source` replaces is kept in the trash:
/// always when a verify found it wasn't what it should be, or it was there
/// before the library followed; else not when only its tags or embedded cover
/// changed, nor for the Holding's cover, which the catalogue can both write
/// again.
pub fn kept(source: &File, own: &File) -> bool {
    let same_audio = own.audio_sha256.is_some() && own.audio_sha256 == source.audio_sha256;
    let cover = own.kind == LibraryFileKind::Cover && own.audio_sha256.is_none();
    own.damaged || own.foreign || !(same_audio || cover)
}

/// Deepest first, so that a folder goes after those inside it.
fn deepest_first(folders: BTreeSet<String>) -> Vec<String> {
    let mut folders: Vec<String> = folders.into_iter().collect();
    folders.sort_by_key(|folder| std::cmp::Reverse(folder.matches('/').count()));
    folders
}

/// The folders files leave with `changes`, any of which may be left empty.
pub fn folders_left(changes: &[FileChange]) -> BTreeSet<String> {
    changes
        .iter()
        .filter_map(|change| match change {
            FileChange::Unwanted { own } => Some(own),
            FileChange::Elsewhere { source, own } | FileChange::Outdated { source, own }
                if own.path != source.path =>
            {
                Some(own)
            }
            _ => None,
        })
        .flat_map(|own| ancestors(&own.path).map(str::to_owned))
        .collect()
}

/// The operations that carry `changes` out, all of one Holding. `needed`
/// says of a folder that others than these files are in it, or will be, so
/// it isn't even tried to be removed.
///
/// An error is a file with no usable hash recorded.
pub fn plan(
    place: Place<'_>,
    changes: &[FileChange],
    needed: impl Fn(&str) -> bool,
) -> Result<Plan, String> {
    let mut making = Making {
        place,
        plan: Plan::default(),
        made: HashSet::new(),
    };
    let lower = |path: &str| path.to_lowercase();
    // Where the files go, and the folders of those.
    let mut targets = HashSet::new();
    let mut folders: HashSet<String> = HashSet::new();
    let mut spelled: HashSet<&str> = HashSet::new();
    for change in changes {
        if let FileChange::Missing { source }
        | FileChange::Outdated { source, .. }
        | FileChange::Elsewhere { source, .. } = change
        {
            targets.insert(lower(&source.path));
            for folder in ancestors(&source.path) {
                spelled.insert(folder);
                folders.insert(lower(folder));
            }
        }
    }
    // A folder that is there under another case than it is to have.
    let respelled = |folder: &str| folders.contains(&lower(folder)) && !spelled.contains(folder);

    for change in changes {
        if let FileChange::Unwanted { own } = change {
            making.trash(own)?;
        }
    }

    // The files that move, and where each is by then.
    let aside = format!("{RENAMING_FOLDER}/{}", place.holding_id);
    let mut moving = Vec::new();
    let mut emptied = BTreeSet::new();
    for change in changes {
        let (source, own) = match change {
            FileChange::Elsewhere { source, own } | FileChange::Outdated { source, own }
                if source.path != own.path =>
            {
                (source, own)
            }
            _ => continue,
        };
        let in_the_way =
            targets.contains(&lower(&own.path)) || ancestors(&own.path).any(&respelled);
        let from = if in_the_way {
            let through = format!("{aside}/{}", own.id);
            making.go(own, &own.path, &through, source)?;
            emptied.extend(
                ancestors(&own.path)
                    .filter(|folder| respelled(folder))
                    .map(str::to_owned),
            );
            through
        } else {
            own.path.clone()
        };
        moving.push((source, own, from));
    }
    for folder in deepest_first(emptied.clone()) {
        making.rmdir(&folder);
    }
    for (source, own, from) in &moving {
        making.go(own, from, &source.path, source)?;
    }

    if let Some(root) = place.source_root {
        for change in changes {
            let (source, own) = match change {
                FileChange::Missing { source } => (source, None),
                FileChange::Outdated { source, own } => (source, Some(own)),
                FileChange::Elsewhere { .. } | FileChange::Unwanted { .. } => continue,
            };
            making.copy(root, source, own)?;
        }
    }

    let mut left = folders_left(changes);
    if moving.iter().any(|(_, own, from)| *from != own.path) {
        left.extend([aside, RENAMING_FOLDER.to_owned()]);
    }
    left.retain(|folder| {
        !spelled.contains(folder.as_str()) && !emptied.contains(folder) && !needed(folder)
    });
    for folder in deepest_first(left) {
        making.rmdir(&folder);
    }
    Ok(making.plan)
}

/// The operations that move all of a Holding's files out of the way of
/// another's, into its folder under [`RENAMING_FOLDER`]: for Holdings that
/// wait for each other's paths. That folder, too. `wanted` has the file each
/// is to be in the end, by its id: that is what a failure is kept by.
pub fn park(
    place: Place<'_>,
    files: &[File],
    wanted: &HashMap<i64, File>,
    needed: impl Fn(&str) -> bool,
) -> Result<(Plan, String), String> {
    let mut making = Making {
        place,
        plan: Plan::default(),
        made: HashSet::new(),
    };
    let aside = format!("{RENAMING_FOLDER}/{}", place.holding_id);
    let mut left = BTreeSet::new();
    for file in files {
        let to = format!("{aside}/{}", file.id);
        if file.path == to {
            continue;
        }
        making.go(file, &file.path, &to, wanted.get(&file.id).unwrap_or(file))?;
        left.extend(ancestors(&file.path).map(str::to_owned));
    }
    left.retain(|folder| !needed(folder) && folder != RENAMING_FOLDER && *folder != aside);
    for folder in deepest_first(left) {
        making.rmdir(&folder);
    }
    Ok((making.plan, aside))
}

/// Remove, at the end of `plan`, the folder of the Holding's own that an
/// attempt to [`park`] it may have left empty.
pub fn tidy(place: Place<'_>, plan: &mut Plan) {
    for folder in [
        format!("{RENAMING_FOLDER}/{}", place.holding_id),
        RENAMING_FOLDER.to_owned(),
    ] {
        let path = joined(place.root, &folder);
        let rmdir = Operation::Rmdir { path };
        if !plan.operations.contains(&rmdir) {
            plan.operations.push(rmdir);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    const PLACE: Place<'static> = Place {
        root: "/m",
        source_root: Some("/s/"),
        holding_id: 7,
        batch: "now",
    };

    fn hash(name: &str) -> String {
        use sha2::Digest;
        Sha256(sha2::Sha256::digest(name.as_bytes()).into()).to_string()
    }

    /// The file with the bytes `bytes` and the audio `audio` (none for "").
    fn file(id: i64, path: &str, bytes: &str, audio: &str, kind: LibraryFileKind) -> File {
        File {
            id,
            path: path.to_owned(),
            kind,
            size: 10,
            sha256: hash(bytes),
            audio_sha256: (!audio.is_empty()).then(|| hash(audio)),
            damaged: false,
            foreign: false,
            audio_bytes: None,
        }
    }

    fn track(id: i64, path: &str, bytes: &str, audio: &str) -> File {
        file(id, path, bytes, audio, LibraryFileKind::Track)
    }

    /// The plan's operations, as `op path` and `op path > path`, without the
    /// folders made.
    fn told(plan: &Plan) -> Vec<String> {
        let name = |path: &str| path.strip_prefix("/m/").unwrap_or(path).to_owned();
        plan.operations
            .iter()
            .filter_map(|operation| {
                Some(match operation {
                    Operation::Mkdir { .. } => return None,
                    Operation::Rmdir { path } => format!("rmdir {}", name(path)),
                    Operation::Move { from, to, .. } => {
                        format!("move {} > {}", name(from), name(to))
                    }
                    Operation::Trash { path, to, .. } => {
                        format!("trash {} > {}", name(path), name(to))
                    }
                    Operation::PlaceCopy {
                        from, to, replaces, ..
                    } => {
                        let how = match replaces {
                            None => "copy",
                            Some(Replaced { keep: None, .. }) => "replace",
                            Some(Replaced { keep: Some(_), .. }) => "keep and replace",
                        };
                        format!("{how} {} > {}", name(from), name(to))
                    }
                    other => format!("{other:?}"),
                })
            })
            .collect()
    }

    /// Carry `plan` out on a disk that holds `own` (paths to hashes), one
    /// that ignores case with `caseless`, checking each operation as the
    /// Agent does. The library's files after it, by path.
    fn carried_out(plan: &Plan, own: &[File], caseless: bool) -> BTreeMap<String, String> {
        let key = |path: &str| {
            if caseless {
                path.to_lowercase()
            } else {
                path.to_owned()
            }
        };
        let mut disk: BTreeMap<String, (String, String)> = own
            .iter()
            .map(|file| {
                let path = format!("/m/{}", file.path);
                (key(&path), (path, file.sha256.clone()))
            })
            .collect();
        let sha = |expect: &Expect| match expect {
            Expect::Sha256(sha256) => sha256.to_string(),
            Expect::WrittenBy(_) => panic!("a Mirror's plan names hashes"),
        };
        let mut folders: HashSet<String> = HashSet::new();
        for operation in &plan.operations {
            match operation {
                Operation::Mkdir { path } => {
                    folders.insert(key(path));
                }
                Operation::Move { from, to, expect }
                | Operation::Trash {
                    path: from,
                    to,
                    expect,
                } => {
                    let (_, there) = disk.remove(&key(from)).expect(from);
                    assert_eq!(there, sha(expect), "{from}");
                    assert!(folders.contains(&key(parent(to))), "no folder for {to}");
                    let before = disk.insert(key(to), (to.clone(), there));
                    assert_eq!(before, None, "something is at {to}");
                }
                Operation::PlaceCopy {
                    to,
                    expect,
                    replaces,
                    ..
                } => {
                    assert!(folders.contains(&key(parent(to))), "no folder for {to}");
                    let before = disk.insert(key(to), (to.clone(), sha(expect)));
                    assert_eq!(
                        before.map(|(_, before)| before),
                        replaces.as_ref().map(|replaced| sha(&replaced.expect)),
                        "{to}"
                    );
                }
                Operation::Rmdir { .. } => {}
                other => panic!("{other:?}"),
            }
        }
        disk.into_values()
            .filter(|(path, _)| !path.contains(TRASH_FOLDER))
            .map(|(path, sha)| (path["/m/".len()..].to_owned(), sha))
            .collect()
    }

    /// The plan from `own` to `source`, which must get there on a disk that
    /// tells case apart and on one that doesn't.
    fn planned(source: &[File], own: &[File]) -> Plan {
        let changes = super::super::compare::files(source, own);
        let plan = plan(PLACE, &changes, |_| false).unwrap();
        let wanted: BTreeMap<String, String> = source
            .iter()
            .map(|file| (file.path.clone(), file.sha256.clone()))
            .collect();
        for caseless in [false, true] {
            assert_eq!(carried_out(&plan, own, caseless), wanted, "{caseless}");
        }
        for about in &plan.about {
            assert!(!matches!(
                plan.operations[about.operation],
                Operation::Mkdir { .. } | Operation::Rmdir { .. }
            ));
        }
        plan
    }

    #[test]
    fn a_file_that_moves_and_is_replaced_is_known_by_what_it_is_to_be() {
        let changes = [
            FileChange::Outdated {
                source: track(1, "B/01.flac", "new tags", "one"),
                own: track(11, "A/01.flac", "old tags", "one"),
            },
            // In the way of itself: it goes through a folder aside.
            FileChange::Outdated {
                source: track(2, "a/02.flac", "new tags too", "two"),
                own: track(12, "A/02.flac", "old tags too", "two"),
            },
        ];
        for source_root in [None, PLACE.source_root] {
            let place = Place {
                source_root,
                ..PLACE
            };
            let plan = plan(place, &changes, |_| false).unwrap();
            let mut about: Vec<(&str, &str)> = plan
                .about
                .iter()
                .map(|about| (about.path.as_str(), about.sha256.as_str()))
                .collect();
            about.sort_unstable();
            about.dedup();
            let (one, two) = (hash("new tags"), hash("new tags too"));
            assert_eq!(about, [("B/01.flac", &*one), ("a/02.flac", &*two)]);
        }
    }

    #[test]
    fn a_new_holding_is_copied_whole() {
        let source = [
            track(1, "A/CD1/1.flac", "x", "a"),
            file(2, "A/cover.jpg", "c", "", LibraryFileKind::Cover),
        ];
        let plan = planned(&source, &[]);
        assert_eq!(
            told(&plan),
            [
                "copy /s/A/CD1/1.flac > A/CD1/1.flac",
                "copy /s/A/cover.jpg > A/cover.jpg",
            ]
        );
        assert_eq!(plan.about[1].copies, Some(2));
        assert_eq!(plan.about[1].path, "A/cover.jpg");
    }

    #[test]
    fn only_what_the_catalogue_can_write_again_isnt_kept() {
        let source = [
            track(1, "A/1.flac", "x2", "a"),
            track(2, "A/2.flac", "y2", "b2"),
            file(3, "A/cover.jpg", "c2", "", LibraryFileKind::Cover),
            file(4, "A/rip.log", "l2", "", LibraryFileKind::Extra),
        ];
        let own = [
            track(11, "A/1.flac", "x", "a"),
            track(12, "A/2.flac", "y", "b"),
            file(13, "A/cover.jpg", "c", "", LibraryFileKind::Cover),
            file(14, "A/rip.log", "l", "", LibraryFileKind::Extra),
        ];
        assert_eq!(
            told(&planned(&source, &own)),
            [
                "replace /s/A/1.flac > A/1.flac",
                "keep and replace /s/A/2.flac > A/2.flac",
                "replace /s/A/cover.jpg > A/cover.jpg",
                "keep and replace /s/A/rip.log > A/rip.log",
            ]
        );
    }

    #[test]
    fn a_renamed_and_retagged_file_moves_and_is_then_replaced() {
        let source = [track(1, "New/1.flac", "x2", "a")];
        let own = [track(11, "Old/1.flac", "x", "a")];
        assert_eq!(
            told(&planned(&source, &own)),
            [
                "move Old/1.flac > New/1.flac",
                "replace /s/New/1.flac > New/1.flac",
                "rmdir Old",
            ]
        );
    }

    #[test]
    fn only_what_is_there_already_is_moved_for_a_source_elsewhere() {
        let source = [
            track(1, "New/1.flac", "x2", "a"),
            track(2, "New/2.flac", "y", "b"),
        ];
        let own = [track(11, "Old/1.flac", "x", "a")];
        let changes = super::super::compare::files(&source, &own);
        let away = Place {
            source_root: None,
            ..PLACE
        };
        let moved = plan(away, &changes, |_| false).unwrap();
        assert_eq!(told(&moved), ["move Old/1.flac > New/1.flac", "rmdir Old"]);
        // What is left then is all to be sent.
        let changes = super::super::compare::files(&source, &[track(11, "New/1.flac", "x", "a")]);
        assert_eq!(changes.len(), 2);
        assert_eq!(plan(away, &changes, |_| false).unwrap(), Plan::default());
    }

    #[test]
    fn swaps_and_chains_go_through_a_folder_of_their_own() {
        let source = [
            track(1, "A/1", "x", "a"),
            track(2, "A/2", "y", "b"),
            track(3, "A/3", "z", "c"),
        ];
        let own = [
            track(11, "A/1", "y", "b"),
            track(12, "A/2", "x", "a"),
            track(13, "A/4", "z", "c"),
        ];
        assert_eq!(
            told(&planned(&source, &own)),
            [
                "move A/2 > .discurator-renaming/7/12",
                "move A/1 > .discurator-renaming/7/11",
                "move .discurator-renaming/7/12 > A/1",
                "move .discurator-renaming/7/11 > A/2",
                "move A/4 > A/3",
                "rmdir .discurator-renaming/7",
                "rmdir .discurator-renaming",
            ]
        );
        // One whose old path another file takes over, and the other way
        // round for one stopped half way.
        planned(
            &[track(1, "A/1", "n", "n"), track(2, "A/2", "x", "a")],
            &[track(11, "A/1", "x", "a")],
        );
        planned(
            &source,
            &[
                track(11, ".discurator-renaming/7/11", "y", "b"),
                track(12, "A/1", "x", "a"),
                track(13, "A/4", "z", "c"),
            ],
        );
    }

    #[test]
    fn a_change_of_case_renames_the_folder_too() {
        let source = [track(1, "The Album/One", "x", "a")];
        let own = [track(11, "The album/one", "x", "a")];
        assert_eq!(
            told(&planned(&source, &own)),
            [
                "move The album/one > .discurator-renaming/7/11",
                "rmdir The album",
                "move .discurator-renaming/7/11 > The Album/One",
                "rmdir .discurator-renaming/7",
                "rmdir .discurator-renaming",
            ]
        );
        // Another file name as well, so only the folder says it.
        planned(&source, &[track(11, "The album/two", "x", "a")]);
    }

    #[test]
    fn a_file_the_source_hasnt_got_makes_way_first() {
        let source = [file(1, "A/cover.jpg", "c2", "", LibraryFileKind::Cover)];
        let own = [
            file(11, "A/Cover.jpg", "c", "", LibraryFileKind::Extra),
            track(12, "B/gone.flac", "x", "a"),
        ];
        assert_eq!(
            told(&planned(&source, &own)),
            [
                "trash A/Cover.jpg > .discurator-trash/now/A/Cover.jpg",
                "trash B/gone.flac > .discurator-trash/now/B/gone.flac",
                "copy /s/A/cover.jpg > A/cover.jpg",
                "rmdir B",
            ]
        );
    }

    #[test]
    fn a_folder_others_are_in_stays() {
        let changes = [FileChange::Unwanted {
            own: track(11, "Artist/A/1", "x", "a"),
        }];
        assert_eq!(
            folders_left(&changes).into_iter().collect::<Vec<_>>(),
            ["Artist", "Artist/A"]
        );
        let plan = plan(PLACE, &changes, |folder| folder == "Artist").unwrap();
        assert_eq!(
            told(&plan),
            [
                "trash Artist/A/1 > .discurator-trash/now/Artist/A/1",
                "rmdir Artist/A",
            ]
        );
    }

    #[test]
    fn a_holding_in_anothers_way_is_parked_whole() {
        let own = [track(11, "A/1", "x", "a"), track(12, "A/2", "y", "b")];
        let wanted = HashMap::from([(12, track(99, "B/2", "z", "b"))]);
        let (plan, folder) = park(PLACE, &own, &wanted, |_| false).unwrap();
        let about: Vec<&str> = plan.about.iter().map(|it| it.path.as_str()).collect();
        assert_eq!(about, ["A/1", "B/2"]);
        assert_eq!(folder, ".discurator-renaming/7");
        assert_eq!(
            told(&plan),
            [
                "move A/1 > .discurator-renaming/7/11",
                "move A/2 > .discurator-renaming/7/12",
                "rmdir A",
            ]
        );
    }
}
