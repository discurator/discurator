//! Which of the files in a folder that is to follow a library are already
//! what it lacks (#1176): a pure function ([`adopt`]) from the source's
//! Holdings, the library's own and what a read of the folder found, to who
//! each file is taken for. The library gets rows for the files taken, as they
//! are on the disk, and everything else follows from comparing those with the
//! source's ([`super::compare`]), so what is shown before and what is done
//! after are the same.
//!
//! - **Matching** goes as in a comparison, but over the whole folder, the
//!   surest first: the right bytes at the right path, the right bytes
//!   anywhere, any other file at a path the source needs, and the right audio
//!   anywhere. Each file is taken once. Of several with the same bytes (a
//!   cover or a log that many albums share), the one lying with most of the
//!   album's other files is taken, so albums don't trade files.
//! - **The library's own Holdings,** if it was an ordinary library: each that
//!   has files of a source Holding's is that Holding's from now on, one for
//!   each ([`pairs`]). The others are gone from the source.
//! - **What goes to the trash** is what lies where a file of the source's is
//!   to be, or had its audio, and the files of Holdings the source hasn't
//!   got, with their Holding. The rest is left alone, also that of an own
//!   Holding that is the source's now, but without it.

use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
};

use super::compare::{self, File, FileChange, Side};
use crate::holdings::LibraryFileKind;

/// A file a read of the folder found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub path: String,
    pub size: u64,
    pub sha256: String,
    pub audio_sha256: Option<String>,
}

/// A Holding the library has of its own, before it follows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Own {
    pub id: i64,
    pub release_id: i64,
    /// Where its tracks are, as far as the server knows.
    pub tracks: Vec<String>,
    /// And its other files.
    pub others: Vec<String>,
}

/// Who the files are taken for. Files are indexes into those found, in order.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Adopted {
    /// By the source Holding's id: the files taken for it.
    pub taken: HashMap<i64, Vec<usize>>,
    /// By the source Holding's id: what is to be done about those and about
    /// what it lacks. The id of a file that is there is its index.
    pub changes: HashMap<i64, Vec<FileChange>>,
    /// Which source Holding each own Holding is of from now on.
    pub same: HashMap<i64, i64>,
    /// The own Holdings the source hasn't got, with the files they have, in
    /// the order given.
    pub gone: Vec<(i64, Vec<usize>)>,
    pub left_alone: Vec<usize>,
}

/// See the module docs. `found` has no path twice.
pub fn adopt(source: &[Side], own: &[Own], found: &[Found]) -> Adopted {
    let mut matching = Matching::new(found);
    for (holding, file) in wanted(source) {
        matching.at(holding, file, |_, found| found.sha256 == file.sha256);
    }
    for holding in source {
        let homes = matching.homes(holding);
        for file in &holding.files {
            matching.anywhere(holding.id, file, Key::Bytes(&file.sha256), &homes);
        }
    }

    let same = pairs(source, own, &matching);
    // Which own Holding each file is known as.
    let owner: HashMap<&str, i64> = own
        .iter()
        .flat_map(|own| {
            own.tracks
                .iter()
                .chain(&own.others)
                .map(|path| (&**path, own.id))
        })
        .collect();
    let owner: Vec<Option<i64>> = found
        .iter()
        .map(|file| owner.get(file.path.as_str()).copied())
        .collect();
    let goes = |index: usize| owner[index].is_some_and(|own| !same.contains_key(&own));

    for (holding, file) in wanted(source) {
        // Not one of another Holding: that is moved or removed with it.
        matching.at(holding, file, |index, _| {
            owner[index].is_none_or(|own| same.get(&own) == Some(&holding))
        });
    }
    for holding in source {
        let homes = matching.homes(holding);
        for file in &holding.files {
            if let Some(audio) = &file.audio_sha256 {
                matching.anywhere(holding.id, file, Key::Audio(audio), &homes);
            }
        }
    }

    let mut adopted = Adopted::default();
    loop {
        // What is still in the way of a file of the source goes with that.
        for (holding, file) in wanted(source) {
            if let Some(&index) = matching.by_path.get(file.path.as_str())
                && matching.takes[index].is_none()
                && !goes(index)
            {
                matching.takes[index] = Some(holding);
            }
        }
        adopted.taken.clear();
        for (index, holding) in matching.takes.iter().enumerate() {
            if let Some(holding) = holding {
                adopted.taken.entry(*holding).or_default().push(index);
            }
        }
        let mut again = false;
        for holding in source {
            let taken: Vec<File> = adopted
                .taken
                .get(&holding.id)
                .into_iter()
                .flatten()
                .map(|&index| as_file(index, &found[index]))
                .collect();
            let changes = compare::files(&holding.files, &taken);
            for change in &changes {
                // The comparison found another for what this one was taken
                // for: it isn't to go for that.
                if let FileChange::Unwanted { own } = change
                    && holding.files.iter().all(|file| file.path != own.path)
                {
                    matching.takes[own.id as usize] = None;
                    again = true;
                }
            }
            adopted.changes.insert(holding.id, changes);
        }
        if !again {
            break;
        }
    }

    adopted.gone = own
        .iter()
        .filter(|own| !same.contains_key(&own.id))
        .map(|own| (own.id, Vec::new()))
        .collect();
    let gone: HashMap<i64, usize> = adopted
        .gone
        .iter()
        .enumerate()
        .map(|(at, (id, _))| (*id, at))
        .collect();
    for (index, holding) in matching.takes.iter().enumerate() {
        if holding.is_none() {
            match owner[index].and_then(|own| gone.get(&own)) {
                Some(&at) => adopted.gone[at].1.push(index),
                None => adopted.left_alone.push(index),
            }
        }
    }
    adopted.same = same;
    adopted
}

/// A file found, as a comparison will see it once it has a row.
fn as_file(index: usize, found: &Found) -> File {
    File {
        id: index as i64,
        path: found.path.clone(),
        kind: LibraryFileKind::Extra,
        size: found.size,
        sha256: found.sha256.clone(),
        audio_sha256: found.audio_sha256.clone(),
        audio_bytes: None,
        damaged: false,
        foreign: true,
    }
}

/// Which own Holding is which of the source's: those of the same Release
/// with a file in common, or one at a path it needs, and those of another
/// with half of their tracks in common. One for each, the surest first.
fn pairs(source: &[Side], own: &[Own], matching: &Matching<'_>) -> HashMap<i64, i64> {
    let mut tracks: HashMap<Key<'_>, HashSet<i64>> = HashMap::new();
    let mut paths: HashMap<&str, i64> = HashMap::new();
    let mut releases: HashMap<i64, i64> = HashMap::new();
    for holding in source {
        releases.insert(holding.id, holding.release_id);
        for file in &holding.files {
            paths.insert(&file.path, holding.id);
            if file.kind == LibraryFileKind::Track {
                let keys = [Some(Key::Bytes(&file.sha256)), audio(&file.audio_sha256)];
                for key in keys.into_iter().flatten() {
                    tracks.entry(key).or_default().insert(holding.id);
                }
            }
        }
    }
    let mut pairs = Vec::new();
    for (at, own) in own.iter().enumerate() {
        // For each Holding of the source: the tracks, and the files at all.
        let mut common: HashMap<i64, (usize, usize)> = HashMap::new();
        let files = own.tracks.iter().map(|path| (path, true));
        for (path, track) in files.chain(own.others.iter().map(|path| (path, false))) {
            let Some(&index) = matching.by_path.get(path.as_str()) else {
                continue;
            };
            let found = &matching.found[index];
            let mut of: HashSet<i64> = HashSet::new();
            if track {
                let keys = [Some(Key::Bytes(&found.sha256)), audio(&found.audio_sha256)];
                of.extend(
                    keys.iter()
                        .flatten()
                        .filter_map(|key| tracks.get(key))
                        .flatten(),
                );
            }
            for holding in &of {
                common.entry(*holding).or_default().0 += 1;
            }
            of.extend(matching.takes[index]);
            of.extend(paths.get(path.as_str()));
            for holding in of {
                common.entry(holding).or_default().1 += 1;
            }
        }
        for (holding, (same_tracks, files)) in common {
            let same_release = releases[&holding] == own.release_id;
            if same_release || (same_tracks > 0 && same_tracks * 2 >= own.tracks.len()) {
                pairs.push((
                    !same_release,
                    Reverse(same_tracks),
                    Reverse(files),
                    at,
                    holding,
                ));
            }
        }
    }
    pairs.sort_unstable();
    let mut same = HashMap::new();
    let mut paired = HashSet::new();
    for (.., at, holding) in pairs {
        if !paired.contains(&holding) && !same.contains_key(&own[at].id) {
            paired.insert(holding);
            same.insert(own[at].id, holding);
        }
    }
    same
}

fn wanted(source: &[Side]) -> impl Iterator<Item = (i64, &File)> {
    source
        .iter()
        .flat_map(|holding| holding.files.iter().map(|file| (holding.id, file)))
}

fn audio(sha256: &Option<String>) -> Option<Key<'_>> {
    sha256.as_deref().map(Key::Audio)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Key<'a> {
    Bytes(&'a str),
    Audio(&'a str),
}

fn split(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}

struct Matching<'a> {
    found: &'a [Found],
    /// For each file, the source Holding it is taken for.
    takes: Vec<Option<i64>>,
    /// The source's files something was taken for, by Holding and path.
    served: HashSet<(i64, &'a str)>,
    by_path: HashMap<&'a str, usize>,
    /// The files with a key in a folder, and with one anywhere: those with the
    /// index of the first that may be free.
    in_folder: HashMap<(&'a str, Key<'a>), Vec<usize>>,
    all: HashMap<Key<'a>, (Vec<usize>, usize)>,
}

/// More files with the same bytes than this say nothing about where an album
/// is.
const TELLING: usize = 20;

impl<'a> Matching<'a> {
    fn new(found: &'a [Found]) -> Self {
        let mut matching = Self {
            found,
            takes: vec![None; found.len()],
            served: HashSet::new(),
            by_path: HashMap::new(),
            in_folder: HashMap::new(),
            all: HashMap::new(),
        };
        for (index, file) in found.iter().enumerate() {
            matching.by_path.insert(&file.path, index);
            let keys = [Some(Key::Bytes(&file.sha256)), audio(&file.audio_sha256)];
            for key in keys.into_iter().flatten() {
                let folder = split(&file.path).0;
                matching
                    .in_folder
                    .entry((folder, key))
                    .or_default()
                    .push(index);
                matching.all.entry(key).or_default().0.push(index);
            }
        }
        matching
    }

    fn take(&mut self, index: usize, holding: i64, file: &'a File) {
        self.takes[index] = Some(holding);
        self.served.insert((holding, &file.path));
    }

    /// Take the file at `file`'s path for it, if it `is` one that will do.
    fn at(&mut self, holding: i64, file: &'a File, is: impl Fn(usize, &Found) -> bool) {
        if self.served.contains(&(holding, file.path.as_str())) {
            return;
        }
        if let Some(&index) = self.by_path.get(file.path.as_str())
            && self.takes[index].is_none()
            && is(index, &self.found[index])
        {
            self.take(index, holding, file);
        }
    }

    /// The folders the files of `holding` are found in, those with most first.
    fn homes(&self, holding: &'a Side) -> Vec<&'a str> {
        let mut folders: HashMap<&str, usize> = HashMap::new();
        for file in &holding.files {
            let keys = [Some(Key::Bytes(&file.sha256)), audio(&file.audio_sha256)];
            let mut at: HashSet<&str> = HashSet::new();
            for key in keys.into_iter().flatten() {
                if let Some((files, _)) = self.all.get(&key)
                    && files.len() <= TELLING
                {
                    at.extend(files.iter().map(|&index| split(&self.found[index].path).0));
                }
            }
            for folder in at {
                *folders.entry(folder).or_default() += 1;
            }
        }
        let mut folders: Vec<(&str, usize)> = folders.into_iter().collect();
        folders.sort_by_key(|(folder, files)| (Reverse(*files), *folder));
        folders.into_iter().map(|(folder, _)| folder).collect()
    }

    /// Take a free file with `key` for `file`: in the first of `homes` that
    /// has one, the one of the same name if there are several; else the first
    /// anywhere.
    fn anywhere(&mut self, holding: i64, file: &'a File, key: Key<'a>, homes: &[&'a str]) {
        if self.served.contains(&(holding, file.path.as_str())) {
            return;
        }
        let Some((all, first)) = self.all.get_mut(&key) else {
            return;
        };
        let takes = &self.takes;
        while all.get(*first).is_some_and(|&index| takes[index].is_some()) {
            *first += 1;
        }
        let Some(&anywhere) = all.get(*first) else {
            return;
        };
        let name = split(&file.path).1;
        let near = homes.iter().find_map(|folder| {
            let here = self.in_folder.get(&(*folder, key))?;
            let free = || here.iter().copied().filter(|&index| takes[index].is_none());
            free()
                .find(|&index| split(&self.found[index].path).1 == name)
                .or_else(|| free().next())
        });
        self.take(near.unwrap_or(anywhere), holding, file);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, bytes: &str, audio: &str) -> File {
        File {
            id: 0,
            path: path.to_owned(),
            kind: LibraryFileKind::Track,
            size: 10,
            sha256: bytes.to_owned(),
            audio_sha256: (!audio.is_empty()).then(|| audio.to_owned()),
            audio_bytes: None,
            damaged: false,
            foreign: false,
        }
    }

    fn side(id: i64, release_id: i64, files: &[(&str, &str, &str)]) -> Side {
        Side {
            id,
            release_id,
            number: 1,
            folder: "A".to_owned(),
            files: files.iter().map(|(p, b, a)| file(p, b, a)).collect(),
        }
    }

    fn found(files: &[(&str, &str, &str)]) -> Vec<Found> {
        files
            .iter()
            .map(|(path, bytes, audio)| Found {
                path: (*path).to_owned(),
                size: 10,
                sha256: (*bytes).to_owned(),
                audio_sha256: (!audio.is_empty()).then(|| (*audio).to_owned()),
            })
            .collect()
    }

    fn own(id: i64, release_id: i64, paths: &[&str]) -> Own {
        Own {
            id,
            release_id,
            tracks: paths.iter().map(|path| (*path).to_owned()).collect(),
            others: vec![],
        }
    }

    /// The paths taken for the source Holding `id`.
    fn taken<'a>(adopted: &Adopted, found: &'a [Found], id: i64) -> Vec<&'a str> {
        adopted.taken.get(&id).map_or_else(Vec::new, |files| {
            files.iter().map(|&at| found[at].path.as_str()).collect()
        })
    }

    #[test]
    fn a_complete_copy_is_taken_whole() {
        let files = [("A/1", "x", "a"), ("A/2", "y", "b"), ("A/c.jpg", "c", "")];
        let there = found(&files);
        let adopted = adopt(&[side(1, 7, &files)], &[], &there);
        assert_eq!(taken(&adopted, &there, 1), ["A/1", "A/2", "A/c.jpg"]);
        assert_eq!(adopted.left_alone, Vec::<usize>::new());
    }

    /// What is to be done for the source Holding `id`.
    fn changes(adopted: &Adopted, id: i64) -> Vec<String> {
        adopted.changes[&id]
            .iter()
            .map(|change| match change {
                FileChange::Missing { source } => format!("copy {}", source.path),
                FileChange::Outdated { source, own } if own.path == source.path => {
                    format!("replace {}", own.path)
                }
                FileChange::Outdated { source, own } => {
                    format!("move and replace {} > {}", own.path, source.path)
                }
                FileChange::Elsewhere { source, own } => {
                    format!("move {} > {}", own.path, source.path)
                }
                FileChange::Unwanted { own } => format!("trash {}", own.path),
            })
            .collect()
    }

    #[test]
    fn what_nobody_needs_is_left_alone() {
        let there = found(&[
            ("B/1", "x", "a"),
            ("B/notes.txt", "n", ""),
            ("Z/9", "y2", "b"),
            ("Z/8", "y2", "b"),
        ]);
        let source = [side(1, 7, &[("A/1", "x", "a"), ("A/2", "y", "b")])];
        let adopted = adopt(&source, &[], &there);
        assert_eq!(
            changes(&adopted, 1),
            ["move B/1 > A/1", "move and replace Z/9 > A/2"]
        );
        assert_eq!(adopted.left_alone, [1, 3]);
    }

    #[test]
    fn what_is_in_the_way_goes() {
        let source = [side(1, 7, &[("A/1", "x", "a"), ("A/2", "y", "b")])];
        let there = found(&[("A/1", "other", "z")]);
        let adopted = adopt(&source, &[], &there);
        assert_eq!(changes(&adopted, 1), ["replace A/1", "copy A/2"]);
        // Also where the right one is only to be moved.
        let there = found(&[("A/1", "other", "z"), ("B/1", "x", "a")]);
        let adopted = adopt(&source, &[], &there);
        let mut told = changes(&adopted, 1);
        told.sort();
        assert_eq!(told, ["copy A/2", "move B/1 > A/1", "trash A/1"]);
        assert_eq!(adopted.left_alone, Vec::<usize>::new());
    }

    #[test]
    fn one_the_comparison_takes_another_for_is_left_alone() {
        // Q/1 is taken for A/1, and what lies at A/2 for that; but that has
        // A/1's bytes too, and will do for it.
        let source = [side(1, 7, &[("A/1", "x", "a"), ("A/2", "y", "b")])];
        let there = found(&[("A/2", "x", "a"), ("Q/1", "x", "a")]);
        let adopted = adopt(&source, &[], &there);
        assert_eq!(changes(&adopted, 1), ["move A/2 > A/1", "copy A/2"]);
        assert_eq!(adopted.left_alone, [1]);
    }

    #[test]
    fn albums_dont_trade_the_files_they_share() {
        // Both renamed, with the same cover and log.
        let source = [
            side(
                1,
                7,
                &[("N1/1", "x", "a"), ("N1/c", "c", ""), ("N1/l", "l", "")],
            ),
            side(
                2,
                8,
                &[("N2/1", "y", "b"), ("N2/c", "c", ""), ("N2/l", "l", "")],
            ),
            side(3, 9, &[("N3/1", "q", "q"), ("N3/c", "c", "")]),
        ];
        let there = found(&[
            ("O1/c", "c", ""),
            ("O1/l", "l", ""),
            ("O1/2", "y", "b"),
            ("O2/c", "c", ""),
            ("O2/l", "l", ""),
            ("O2/1", "x", "a"),
        ]);
        let adopted = adopt(&source, &[], &there);
        assert_eq!(taken(&adopted, &there, 1), ["O2/c", "O2/l", "O2/1"]);
        assert_eq!(taken(&adopted, &there, 2), ["O1/c", "O1/l", "O1/2"]);
        assert_eq!(taken(&adopted, &there, 3), Vec::<&str>::new());
    }

    #[test]
    fn own_holdings_become_the_sources_or_go() {
        let source = [
            side(1, 7, &[("A/1", "x", "a"), ("A/2", "y", "b")]),
            side(2, 8, &[("B/1", "z", "c")]),
        ];
        let there = found(&[
            ("A/1", "x", "a"),
            ("A/2", "y2", "b"),
            ("A/3", "w", "w"),
            ("Copy/1", "x", "a"),
            ("Old/1", "z9", "z9"),
            ("Old/2", "v", "v"),
        ]);
        let own = [
            own(10, 9, &["Copy/1"]),
            own(11, 7, &["A/1", "A/2", "A/3", "A/gone"]),
            // Of a Release the source has, but another rip of it, elsewhere.
            own(12, 8, &["Old/1", "Old/2"]),
        ];
        let adopted = adopt(&source, &own, &there);
        assert_eq!(adopted.same, HashMap::from([(11, 1)]));
        assert_eq!(adopted.gone, [(10, vec![3]), (12, vec![4, 5])]);
        // Its extra file isn't trashed.
        assert_eq!(adopted.left_alone, [2]);
        assert_eq!(changes(&adopted, 1), ["replace A/2"]);
        assert_eq!(changes(&adopted, 2), ["copy B/1"]);
    }

    #[test]
    fn another_album_in_the_same_place_goes_whole() {
        let source = [side(1, 7, &[("A/1", "x", "a"), ("A/2", "y", "b")])];
        let there = found(&[("A/1", "p", "p"), ("A/2", "q", "q"), ("A/3", "r", "r")]);
        // Of another Release: it isn't an older version of this one.
        let adopted = adopt(&source, &[own(10, 9, &["A/1", "A/2", "A/3"])], &there);
        assert_eq!(adopted.gone, [(10, vec![0, 1, 2])]);
        assert_eq!(changes(&adopted, 1), ["copy A/1", "copy A/2"]);
        // Of the same one, it is.
        let adopted = adopt(&source, &[own(10, 7, &["A/1", "A/2", "A/3"])], &there);
        assert_eq!(adopted.same, HashMap::from([(10, 1)]));
        assert_eq!(changes(&adopted, 1), ["replace A/1", "replace A/2"]);
        assert_eq!(adopted.left_alone, [2]);
    }

    #[test]
    fn one_track_in_common_doesnt_make_an_album_another() {
        let source = [side(1, 7, &[("A/1", "x", "a"), ("A/2", "y", "b")])];
        let there = found(&[
            ("Best/1", "x", "a"),
            ("Best/2", "q", "q"),
            ("Best/3", "r", "r"),
        ]);
        let best = own(10, 9, &["Best/1", "Best/2", "Best/3"]);
        let adopted = adopt(&source, &[best], &there);
        assert_eq!(adopted.gone, [(10, vec![1, 2])]);
        assert_eq!(changes(&adopted, 1), ["move Best/1 > A/1", "copy A/2"]);
    }

    #[test]
    fn each_own_holding_is_one_of_the_sources() {
        let source = [
            side(1, 7, &[("A/1", "x", "a"), ("A/2", "y", "b")]),
            side(2, 8, &[("A/3", "z", "c")]),
        ];
        let there = found(&[("A/1", "x", "a"), ("A/2", "y", "b"), ("A/3", "z", "c")]);
        // One own Holding with both, of the smaller one's Release.
        let adopted = adopt(&source, &[own(10, 8, &["A/1", "A/2", "A/3"])], &there);
        assert_eq!(adopted.same, HashMap::from([(10, 2)]));
        assert_eq!(taken(&adopted, &there, 1), ["A/1", "A/2"]);
        assert_eq!(changes(&adopted, 1), Vec::<String>::new());
        assert_eq!((adopted.gone, adopted.left_alone), (vec![], vec![]));
    }
}
