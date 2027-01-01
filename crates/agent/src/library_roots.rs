//! The roots this Agent allows Media libraries under
//! (`allowed_library_roots`), and the check that keeps every file operation
//! inside them.
//!
//! The Agent reports its roots as configured, and the server refuses a
//! library anywhere else. But the server isn't trusted to get that right:
//! a buggy or hostile one must not be able to make the Agent write outside
//! them. So every path the Agent is told to work in goes through
//! [`LibraryRoots::check`] first, on the real filesystem: it resolves
//! symlinks in the path and in the roots, and refuses a relative path or one
//! with `..`, before comparing them level by level.

use std::{
    fmt, io,
    path::{Component, Path, PathBuf},
};

/// The configured roots.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LibraryRoots {
    roots: Vec<PathBuf>,
}

/// Why a path isn't one the Agent works in.
#[derive(Debug)]
pub enum RootError {
    /// Not absolute, or with a `..` level, or not UTF-8.
    Malformed(String),
    /// Resolved, it is outside every allowed root.
    NotAllowed { path: PathBuf, resolved: PathBuf },
    /// Something else is where one of its folders belongs: what, as
    /// [`in_the_way`] says it.
    InTheWay(String),
    /// It, or the part of it that exists, couldn't be resolved.
    Unresolvable { path: PathBuf, error: io::Error },
}

impl fmt::Display for RootError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed(why) | Self::InTheWay(why) => f.write_str(why),
            Self::NotAllowed { path, resolved } if path == resolved => write!(
                f,
                "{} isn't under any of the allowed library roots",
                path.display()
            ),
            Self::NotAllowed { path, resolved } => write!(
                f,
                "{} is {}, which isn't under any of the allowed library roots",
                path.display(),
                resolved.display()
            ),
            Self::Unresolvable { path, error } => {
                write!(f, "couldn't resolve {}: {error}", path.display())
            }
        }
    }
}

impl std::error::Error for RootError {}

impl LibraryRoots {
    /// The roots from the configuration: each absolute, without `..`, and
    /// UTF-8, or it is refused. Repeated and trailing `/` and `.` levels are
    /// removed; a root needn't exist yet.
    pub fn new(roots: impl IntoIterator<Item = PathBuf>) -> Result<Self, RootError> {
        let roots = roots
            .into_iter()
            .map(|root| lexical(&root))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self { roots })
    }

    /// The roots as configured, to report to the server.
    pub fn reported(&self) -> Vec<String> {
        self.roots
            .iter()
            .map(|root| root.to_str().expect("checked to be UTF-8").to_owned())
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        self.roots.is_empty()
    }

    /// `path`, resolved, if it is one of the roots or inside one: the path
    /// to work in. The part of `path` that exists is resolved with every
    /// symlink followed, and so is each root; a root that doesn't exist
    /// allows nothing. The rest of `path` (a library folder not made yet) is
    /// added to it level by level, which can't leave it, since `..` is
    /// refused.
    pub fn check(&self, path: &Path) -> Result<PathBuf, RootError> {
        let path = lexical(path)?;
        let resolved = resolve(&path)?;
        let allowed = self
            .roots
            .iter()
            .filter_map(|root| std::fs::canonicalize(root).ok())
            .any(|root| resolved.starts_with(&root));
        if allowed {
            Ok(resolved)
        } else {
            Err(RootError::NotAllowed { path, resolved })
        }
    }
}

/// `path` with repeated and trailing `/` and `.` levels removed. Refused if
/// it is relative, has `..`, or isn't UTF-8.
fn lexical(path: &Path) -> Result<PathBuf, RootError> {
    if path.to_str().is_none() {
        return Err(RootError::Malformed(format!(
            "{} isn't UTF-8",
            path.display()
        )));
    }
    if !path.is_absolute() {
        return Err(RootError::Malformed(format!(
            "{} isn't an absolute path",
            path.display()
        )));
    }
    let mut clean = PathBuf::new();
    for component in path.components() {
        match component {
            Component::RootDir | Component::Prefix(_) | Component::Normal(_) => {
                clean.push(component)
            }
            Component::CurDir => {}
            Component::ParentDir => {
                return Err(RootError::Malformed(format!(
                    "{} has a `..` in it",
                    path.display()
                )));
            }
        }
    }
    Ok(clean)
}

/// `path` (absolute, without `..`) with symlinks resolved: its deepest
/// existing ancestor canonicalised, and the levels that don't exist yet
/// added to that.
fn resolve(path: &Path) -> Result<PathBuf, RootError> {
    let mut existing = path;
    let mut missing = Vec::new();
    loop {
        match std::fs::canonicalize(existing) {
            Ok(mut resolved) => {
                resolved.extend(missing.iter().rev());
                return Ok(resolved);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let Some(parent) = existing.parent() else {
                    return Err(RootError::Unresolvable {
                        path: path.to_owned(),
                        error,
                    });
                };
                missing.push(
                    existing
                        .file_name()
                        .expect("not the root, so it has a name"),
                );
                existing = parent;
            }
            Err(error) => {
                // The error names the whole path, however far up the file is
                // that keeps it from being one (#1410).
                if error.kind() == io::ErrorKind::NotADirectory
                    && let Some(why) = in_the_way(path)
                {
                    return Err(RootError::InTheWay(why));
                }
                return Err(RootError::Unresolvable {
                    path: path.to_owned(),
                    error,
                });
            }
        }
    }
}

/// What keeps `path` from being a folder, for people, if something else is
/// there or at a level above it: the topmost, by its own path, so that every
/// step it stops says the same. It only looks.
pub fn in_the_way(path: &Path) -> Option<String> {
    let mut levels: Vec<&Path> = path.ancestors().collect();
    levels.reverse();
    levels.into_iter().find_map(|level| {
        let what = match std::fs::metadata(level) {
            Ok(metadata) if metadata.is_dir() => return None,
            Ok(_) => "isn't a directory",
            Err(_) if level.is_symlink() => "is a symbolic link that leads nowhere",
            Err(_) => return None,
        };
        Some(format!("{} is there, and {what}", level.display()))
    })
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    /// A fresh directory for one test, removed when it ends.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("discurator-agent-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            // macOS's temp dir is behind a symlink (/var → /private/var).
            Self(std::fs::canonicalize(&dir).unwrap())
        }

        fn dir(&self, relative: &str) -> PathBuf {
            let dir = self.0.join(relative);
            std::fs::create_dir_all(&dir).unwrap();
            dir
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn roots(roots: &[&Path]) -> LibraryRoots {
        LibraryRoots::new(roots.iter().map(|root| root.to_path_buf())).unwrap()
    }

    #[test]
    fn configured_roots_are_absolute_without_parent_levels() {
        let roots =
            LibraryRoots::new([PathBuf::from("/srv/music/"), PathBuf::from("//mnt//./usb")])
                .unwrap();
        assert_eq!(roots.reported(), ["/srv/music", "/mnt/usb"]);
        for bad in ["srv/music", "./music", "/srv/../etc", ""] {
            assert!(
                matches!(
                    LibraryRoots::new([PathBuf::from(bad)]),
                    Err(RootError::Malformed(_))
                ),
                "{bad:?}"
            );
        }
        assert!(LibraryRoots::default().is_empty());
    }

    #[test]
    fn paths_in_a_root_are_allowed_and_others_not() {
        let scratch = Scratch::new("allowed");
        let music = scratch.dir("music");
        let other = scratch.dir("other");
        let musicals = scratch.dir("musicals");
        let roots = roots(&[&music]);
        assert_eq!(roots.check(&music).unwrap(), music);
        let lossless = scratch.dir("music/lossless");
        assert_eq!(roots.check(&lossless).unwrap(), lossless);
        // Not made yet: resolved through the part that exists.
        assert_eq!(
            roots.check(&music.join("new/deeper")).unwrap(),
            music.join("new/deeper")
        );
        assert_eq!(
            roots
                .check(&PathBuf::from(format!("{}//./lossless/", music.display())))
                .unwrap(),
            lossless
        );
        for outside in [&other, &musicals, &scratch.0, &PathBuf::from("/")] {
            assert!(
                matches!(roots.check(outside), Err(RootError::NotAllowed { .. })),
                "{}",
                outside.display()
            );
        }
        assert!(matches!(
            LibraryRoots::default().check(&music),
            Err(RootError::NotAllowed { .. })
        ));
    }

    #[test]
    fn parent_levels_and_relative_paths_are_refused_before_anything_else() {
        let scratch = Scratch::new("dotdot");
        let music = scratch.dir("music");
        let roots = roots(&[&music]);
        // `music/../music` is inside, but `..` is refused all the same.
        for bad in [
            music.join("../music"),
            music.join("lossless/../../other"),
            PathBuf::from("music"),
            PathBuf::from("./lossless"),
        ] {
            assert!(
                matches!(roots.check(&bad), Err(RootError::Malformed(_))),
                "{}",
                bad.display()
            );
        }
    }

    #[test]
    fn symlinks_out_of_a_root_are_followed_and_refused() {
        let scratch = Scratch::new("symlinks");
        let music = scratch.dir("music");
        let secret = scratch.dir("secret");
        symlink(&secret, music.join("escape")).unwrap();
        let roots = roots(&[&music]);
        let error = roots.check(&music.join("escape")).unwrap_err();
        assert!(
            matches!(&error, RootError::NotAllowed { resolved, .. } if *resolved == secret),
            "{error}"
        );
        assert!(error.to_string().contains("isn't under"), "{error}");
        // Below the link too, existing or not.
        assert!(matches!(
            roots.check(&music.join("escape/new/album")),
            Err(RootError::NotAllowed { .. })
        ));
    }

    #[test]
    fn what_is_where_a_folder_belongs_is_named() {
        let scratch = Scratch::new("in-the-way");
        let music = scratch.dir("music");
        let artist = scratch.dir("music/Artist");
        let roots = roots(&[&music]);
        let album = artist.join("Album");
        std::fs::write(&album, b"not ours").unwrap();
        let said = format!("{} is there, and isn't a directory", album.display());
        // However far below it, a folder or a file.
        for below in ["CD1", "CD1/scans", "01.flac"] {
            let error = roots.check(&album.join(below)).unwrap_err();
            assert_eq!(error.to_string(), said, "{below}");
        }
        assert_eq!(in_the_way(&album), Some(said));
        // Through a link, by the name it was asked for.
        let linked = artist.join("Linked");
        symlink(&album, &linked).unwrap();
        assert_eq!(
            roots.check(&linked.join("CD1")).unwrap_err().to_string(),
            format!("{} is there, and isn't a directory", linked.display())
        );
        assert_eq!(in_the_way(&artist), None);
        assert_eq!(in_the_way(&artist.join("Other/CD1")), None);
        assert_eq!(std::fs::read(&album).unwrap(), b"not ours");
    }

    #[test]
    fn symlinks_into_a_root_and_symlinked_roots_are_allowed() {
        let scratch = Scratch::new("linked");
        let disk = scratch.dir("disk/music");
        let link = scratch.0.join("music");
        symlink(&disk, &link).unwrap();
        // The root as configured is a symlink to where the files are.
        let roots = roots(&[&link]);
        assert_eq!(roots.reported(), [link.to_str().unwrap()]);
        assert_eq!(
            roots.check(&link.join("lossless")).unwrap(),
            disk.join("lossless")
        );
        // The real path is the same place, so it is allowed too.
        assert_eq!(roots.check(&disk).unwrap(), disk);
        // A link from outside into the root resolves to inside it.
        let shortcut = scratch.0.join("shortcut");
        symlink(&disk, &shortcut).unwrap();
        assert_eq!(roots.check(&shortcut).unwrap(), disk);
    }

    #[test]
    fn a_root_that_doesnt_exist_allows_nothing() {
        let scratch = Scratch::new("missing");
        let gone = scratch.0.join("unmounted");
        let roots = roots(&[&gone]);
        assert!(matches!(
            roots.check(&gone.join("music")),
            Err(RootError::NotAllowed { .. })
        ));
    }
}
