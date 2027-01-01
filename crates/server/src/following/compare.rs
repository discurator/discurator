//! What a Mirror lacks of its source library ([`compare`]): a pure function
//! over the rows of both, as [`super::load`] reads them. It goes by what the
//! server has recorded, never by what a disk says (ADR 0021): a Mirror's
//! files should have the hashes recorded for the source's. What a verify
//! found on the Mirror's disk is recorded too, and goes before what should be
//! there ([`File::damaged`]).
//!
//! A Transcoded library's rules are others (its files are converted from the
//! source's, at paths of its own), and get their own comparison (#87).

use std::collections::{HashMap, HashSet};

use discurator_protocol::jobs::metadata_only_size;

use crate::holdings::LibraryFileKind;

/// One file of a Holding, as its row says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    pub id: i64,
    /// Relative to its library's root.
    pub path: String,
    pub kind: LibraryFileKind,
    pub size: u64,
    pub sha256: String,
    pub audio_sha256: Option<String>,
    /// How long that audio is, where an edit of the file's tags or cover can
    /// be sent without it ([`metadata_only`]).
    pub audio_bytes: Option<u64>,
    /// A verify found this on the following library's disk, instead of what
    /// its row says: the hashes are those found.
    pub damaged: bool,
    /// It was in the following library's folder before it followed, and isn't
    /// the source's file (#1176): whatever it is, nobody else may have it.
    pub foreign: bool,
}

/// One Holding with its files, of the source or of the following library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Side {
    pub id: i64,
    pub release_id: i64,
    pub number: i32,
    pub folder: String,
    pub files: Vec<File>,
}

/// A source library's Holding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceHolding {
    pub holding: Side,
    /// A job or a Transfer of it hasn't ended: its files may be changing,
    /// so the following library waits with it.
    pub busy: bool,
}

/// A following library's Holding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnHolding {
    pub holding: Side,
    /// The source Holding it is of; `None` once the source has it no longer.
    pub source_holding_id: Option<i64>,
    /// An Administrator keeps it though the source has it no longer: it isn't
    /// to go.
    pub kept: bool,
}

/// Files of a Holding the following library has removed, still at their
/// places on its disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Removed {
    pub id: i64,
    pub files: Vec<File>,
}

/// What is to be done about one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileChange {
    /// The following library hasn't got it.
    Missing { source: File },
    /// It has an older version of it: the bytes differ. `own` may be at
    /// another path than the source's file, renamed and changed since.
    Outdated { source: File, own: File },
    /// It has it, byte for byte, at another path than the source.
    Elsewhere { source: File, own: File },
    /// The source hasn't got it (any longer).
    Unwanted { own: File },
}

impl FileChange {
    /// The bytes that have to be brought from the source for it: the whole
    /// file, or what of it isn't audio.
    pub fn bytes(&self) -> u64 {
        match self {
            Self::Missing { source } => source.size,
            Self::Outdated { source, own } => metadata_only(own, source).unwrap_or(source.size),
            Self::Elsewhere { .. } | Self::Unwanted { .. } => 0,
        }
    }
}

/// How many bytes are sent of `source` to take the place of `own` when its
/// audio, which is the same, isn't (#1173); `None` when all of it is.
pub fn metadata_only(own: &File, source: &File) -> Option<u64> {
    if source.audio_sha256 != own.audio_sha256 {
        return None;
    }
    metadata_only_size(source.size, source.audio_bytes?)
}

/// Which Holding a [`Difference`] is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Subject {
    /// The source's, which the following library hasn't got.
    New { source: i64 },
    /// The following library's `own`, of the source's `source`.
    Followed { source: i64, own: i64 },
    /// The following library's, which the source hasn't got any longer.
    Unwanted { own: i64 },
    /// One already forgotten, whose files are still there
    /// (`removed_holdings`).
    Removed { removed: i64 },
}

/// One Holding that isn't as the source has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Difference {
    pub subject: Subject,
    /// By path; empty when only the folder or its number differ.
    pub files: Vec<FileChange>,
    /// Left for later: the source Holding is busy.
    pub busy: bool,
}

/// What a following library lacks: the Holdings that aren't as its source's,
/// the source's first in the order given, then those to go.
pub fn compare(
    source: &[SourceHolding],
    own: &[OwnHolding],
    removed: &[Removed],
) -> Vec<Difference> {
    let of: HashMap<i64, &OwnHolding> = own
        .iter()
        .filter_map(|own| Some((own.source_holding_id?, own)))
        .collect();
    let mut differences = Vec::new();
    for SourceHolding { holding, busy } in source {
        let (subject, files, renamed) = match of.get(&holding.id) {
            Some(own) => (
                Subject::Followed {
                    source: holding.id,
                    own: own.holding.id,
                },
                files(&holding.files, &own.holding.files),
                (&holding.folder, holding.number) != (&own.holding.folder, own.holding.number)
                    || holding.release_id != own.holding.release_id,
            ),
            None => (
                Subject::New { source: holding.id },
                files(&holding.files, &[]),
                false,
            ),
        };
        if renamed || !files.is_empty() {
            differences.push(Difference {
                subject,
                files,
                busy: *busy,
            });
        }
    }
    let wanted: HashSet<i64> = source.iter().map(|source| source.holding.id).collect();
    for own in own {
        if !own.kept && own.source_holding_id.is_none_or(|id| !wanted.contains(&id)) {
            differences.push(Difference {
                subject: Subject::Unwanted {
                    own: own.holding.id,
                },
                files: files(&[], &own.holding.files),
                busy: false,
            });
        }
    }
    for removed in removed {
        if !removed.files.is_empty() {
            differences.push(Difference {
                subject: Subject::Removed {
                    removed: removed.id,
                },
                files: files(&[], &removed.files),
                busy: false,
            });
        }
    }
    differences
}

/// What of `own` isn't as `source`, by path. Each of `own`'s files is taken
/// for one of the source's at most, the surest match first: the same bytes
/// at the same path (nothing to do), the same bytes anywhere (moved, so two
/// files that swapped names are both only moved), the same path, and the
/// same audio (renamed and retagged at once).
pub(super) fn files(source: &[File], own: &[File]) -> Vec<FileChange> {
    let mut left: Vec<&File> = own.iter().collect();
    let mut wanted: Vec<&File> = source.iter().collect();
    wanted.sort_by(|a, b| a.path.cmp(&b.path));
    left.sort_by(|a, b| a.path.cmp(&b.path));
    let mut changes = Vec::new();
    let mut pass = |matches: &dyn Fn(&File, &File) -> bool,
                    change: &dyn Fn(&File, &File) -> Option<FileChange>| {
        wanted.retain(|source| {
            let Some(at) = left.iter().position(|own| matches(source, own)) else {
                return true;
            };
            let own = left.remove(at);
            changes.extend(change(source, own));
            false
        });
    };
    let pair = |source: &File, own: &File| (source.clone(), own.clone());
    let outdated = |source: &File, own: &File| {
        let (source, own) = pair(source, own);
        Some(FileChange::Outdated { source, own })
    };
    pass(
        &|source, own| source.path == own.path && source.sha256 == own.sha256,
        &|_, _| None,
    );
    pass(
        &|source, own| source.sha256 == own.sha256,
        &|source, own| {
            let (source, own) = pair(source, own);
            Some(FileChange::Elsewhere { source, own })
        },
    );
    pass(&|source, own| source.path == own.path, &outdated);
    pass(
        &|source, own| source.audio_sha256.is_some() && source.audio_sha256 == own.audio_sha256,
        &outdated,
    );
    changes.extend(wanted.into_iter().map(|source| FileChange::Missing {
        source: source.clone(),
    }));
    changes.extend(
        left.into_iter()
            .map(|own| FileChange::Unwanted { own: own.clone() }),
    );
    changes.sort_by(|a, b| path(a).cmp(path(b)));
    changes
}

fn path(change: &FileChange) -> &str {
    match change {
        FileChange::Missing { source }
        | FileChange::Outdated { source, .. }
        | FileChange::Elsewhere { source, .. } => &source.path,
        FileChange::Unwanted { own } => &own.path,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file whose hash is `bytes` and whose audio is `audio` (none for
    /// ""), 10 bytes long.
    fn file(path: &str, bytes: &str, audio: &str) -> File {
        File {
            damaged: false,
            foreign: false,
            audio_bytes: None,
            id: 0,
            path: path.to_owned(),
            kind: if audio.is_empty() {
                LibraryFileKind::Cover
            } else {
                LibraryFileKind::Track
            },
            size: 10,
            sha256: bytes.to_owned(),
            audio_sha256: (!audio.is_empty()).then(|| audio.to_owned()),
        }
    }

    fn side(id: i64, folder: &str, files: &[File]) -> Side {
        Side {
            id,
            release_id: 7,
            number: 1,
            folder: folder.to_owned(),
            files: files.to_vec(),
        }
    }

    fn source(id: i64, files: &[File]) -> SourceHolding {
        SourceHolding {
            holding: side(id, "A", files),
            busy: false,
        }
    }

    fn own(id: i64, of: Option<i64>, files: &[File]) -> OwnHolding {
        OwnHolding {
            holding: side(id, "A", files),
            source_holding_id: of,
            kept: false,
        }
    }

    /// The changes as `what path [from path]`, for reading in an assert.
    fn told(changes: &[FileChange]) -> Vec<String> {
        changes
            .iter()
            .map(|change| match change {
                FileChange::Missing { source } => format!("missing {}", source.path),
                FileChange::Outdated { source, own } => {
                    format!("outdated {} from {}", source.path, own.path)
                }
                FileChange::Elsewhere { source, own } => {
                    format!("elsewhere {} from {}", source.path, own.path)
                }
                FileChange::Unwanted { own } => format!("unwanted {}", own.path),
            })
            .collect()
    }

    #[test]
    fn the_same_files_are_in_step() {
        let files = [file("A/1", "x", "a"), file("A/cover.jpg", "c", "")];
        let reversed = [files[1].clone(), files[0].clone()];
        assert_eq!(
            compare(&[source(1, &files)], &[own(2, Some(1), &reversed)], &[]),
            []
        );
        // Nothing to bring of a Holding with no files yet.
        assert_eq!(compare(&[source(1, &[])], &[], &[]), []);
    }

    #[test]
    fn a_holding_it_hasnt_got_is_missing_whole() {
        let files = [file("A/2", "y", "b"), file("A/1", "x", "a")];
        let found = compare(&[source(1, &files)], &[], &[]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].subject, Subject::New { source: 1 });
        assert_eq!(told(&found[0].files), ["missing A/1", "missing A/2"]);
        assert_eq!(
            found[0].files.iter().map(FileChange::bytes).sum::<u64>(),
            20
        );
    }

    #[test]
    fn each_file_is_taken_for_the_surest_match() {
        let is = [
            file("A/1", "x2", "a"),        // retagged where it is
            file("A/2 new", "y", "b"),     // renamed
            file("A/3 new", "z2", "c"),    // renamed and retagged
            file("A/4", "w2", "d2"),       // ripped again
            file("A/5", "v", "e"),         // new
            file("A/cover.jpg", "c2", ""), // another cover
        ];
        let was = [
            file("A/1", "x", "a"),
            file("A/2", "y", "b"),
            file("A/3", "z", "c"),
            file("A/4", "w", "d"),
            file("A/cover.jpg", "c", ""),
            file("A/notes.txt", "n", ""),
        ];
        let found = compare(&[source(1, &is)], &[own(2, Some(1), &was)], &[]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].subject, Subject::Followed { source: 1, own: 2 });
        assert_eq!(
            told(&found[0].files),
            [
                "outdated A/1 from A/1",
                "elsewhere A/2 new from A/2",
                "outdated A/3 new from A/3",
                "outdated A/4 from A/4",
                "missing A/5",
                "outdated A/cover.jpg from A/cover.jpg",
                "unwanted A/notes.txt",
            ]
        );
        // The renamed one brings nothing.
        assert_eq!(
            found[0].files.iter().map(FileChange::bytes).sum::<u64>(),
            50
        );
    }

    #[test]
    fn swapped_and_chained_names_only_move() {
        let is = [
            file("A/1", "x", "a"),
            file("A/2", "y", "b"),
            file("A/3", "z", "c"),
        ];
        let was = [
            file("A/1", "y", "b"),
            file("A/2", "x", "a"),
            file("A/4", "z", "c"),
        ];
        let found = compare(&[source(1, &is)], &[own(2, Some(1), &was)], &[]);
        assert_eq!(
            told(&found[0].files),
            [
                "elsewhere A/1 from A/2",
                "elsewhere A/2 from A/1",
                "elsewhere A/3 from A/4",
            ]
        );
        // A change of case only is a rename too.
        let found = compare(
            &[source(1, &[file("A/one", "x", "a")])],
            &[own(2, Some(1), &[file("A/One", "x", "a")])],
            &[],
        );
        assert_eq!(told(&found[0].files), ["elsewhere A/one from A/One"]);
    }

    #[test]
    fn only_metadata_is_sent_when_the_audio_is_there() {
        let sized = |bytes: &str, audio: &str, size, audio_bytes| File {
            size,
            audio_bytes,
            ..file("a.flac", bytes, audio)
        };
        let sent = |source: File, own: File| {
            let found = files(std::slice::from_ref(&source), &[own]);
            let [change @ FileChange::Outdated { .. }] = &found[..] else {
                panic!("{found:?}");
            };
            change.bytes()
        };
        let own = sized("old", "x", 990, Some(900));
        // 8 bytes say how much of it is before the audio.
        assert_eq!(sent(sized("new", "x", 1000, Some(900)), own.clone()), 108);
        // Other audio, a length nobody knows, and next to no audio.
        assert_eq!(sent(sized("new", "y", 1000, Some(900)), own.clone()), 1000);
        assert_eq!(sent(sized("new", "x", 1000, None), own.clone()), 1000);
        assert_eq!(sent(sized("new", "x", 1000, Some(5)), own), 1000);
        // Files with no audio are never the same in that.
        let cover = |bytes| file("cover.jpg", bytes, "");
        assert_eq!(sent(cover("new"), cover("old")), 10);
    }

    #[test]
    fn two_files_with_the_same_bytes_are_two() {
        let is = [file("A/1", "x", "a"), file("A/2", "x", "a")];
        let found = compare(
            &[source(1, &is)],
            &[own(2, Some(1), &[file("A/2", "x", "a")])],
            &[],
        );
        assert_eq!(told(&found[0].files), ["missing A/1"]);
    }

    #[test]
    fn a_folder_or_number_of_its_own_is_a_difference() {
        let files = [file("A/1", "x", "a")];
        let mut renamed = own(2, Some(1), &files);
        renamed.holding.number = 2;
        let found = compare(&[source(1, &files)], &[renamed], &[]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].files, []);
    }

    #[test]
    fn a_busy_source_holding_is_left_for_later() {
        let mut busy = source(1, &[file("A/1", "x", "a")]);
        busy.busy = true;
        assert!(compare(&[busy], &[], &[])[0].busy);
    }

    #[test]
    fn what_the_source_hasnt_got_is_to_go() {
        let files = [file("A/1", "x", "a")];
        // Its source Holding is gone, is in another library now, or was
        // forgotten here already.
        let found = compare(
            &[source(1, &files)],
            &[
                own(2, Some(1), &files),
                own(3, None, &files),
                own(4, Some(9), &files),
            ],
            &[
                Removed {
                    id: 5,
                    files: files.to_vec(),
                },
                Removed {
                    id: 6,
                    files: Vec::new(),
                },
            ],
        );
        assert_eq!(
            found.iter().map(|found| found.subject).collect::<Vec<_>>(),
            [
                Subject::Unwanted { own: 3 },
                Subject::Unwanted { own: 4 },
                Subject::Removed { removed: 5 },
            ]
        );
        assert!(
            found
                .iter()
                .all(|found| told(&found.files) == ["unwanted A/1"])
        );
        assert_eq!(found[0].files[0].bytes(), 0);
    }

    #[test]
    fn what_is_kept_stays_until_the_source_has_it_again() {
        let files = [file("A/1", "x", "a")];
        let kept = |of| OwnHolding {
            kept: true,
            ..own(2, of, &files)
        };
        assert_eq!(compare(&[], &[kept(None), kept(Some(9))], &[]), []);
        let now = [file("A/1", "y", "a")];
        let found = compare(&[source(1, &now)], &[kept(Some(1))], &[]);
        assert_eq!(found[0].subject, Subject::Followed { source: 1, own: 2 });
    }
}
