//! Faults the tests make on purpose, in the Agent's own tests and in a build
//! with the `faults` feature only, which the server's tests turn on and no
//! build that is shipped has.
//!
//! [`unreadable`] makes a file one that the disk can't read, as a failing
//! disk does (#1475). Taking away the permission to read it wouldn't do in
//! CI, whose containers run the tests as root.

use std::{
    collections::HashSet,
    fs::{self, File},
    io,
    os::unix::fs::MetadataExt,
    path::Path,
    sync::{Mutex, PoisonError},
};

/// The files that can't be read, by filesystem and inode: like bad sectors,
/// they go with a file that is renamed, and not with another that is put in
/// its place.
static UNREADABLE: Mutex<Option<HashSet<(u64, u64)>>> = Mutex::new(None);

/// A file that can't be read, until this is dropped. Drop it before the file
/// is deleted: another could get its inode.
#[must_use]
pub struct Unreadable((u64, u64));

/// Make every read of the file at `path` fail with an I/O error from here
/// on, wherever it is moved. It can still be looked at, moved and deleted.
pub fn unreadable(path: &Path) -> Unreadable {
    let metadata = fs::metadata(path).unwrap();
    let file = (metadata.dev(), metadata.ino());
    UNREADABLE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get_or_insert_default()
        .insert(file);
    Unreadable(file)
}

impl Drop for Unreadable {
    fn drop(&mut self) {
        if let Some(files) = &mut *UNREADABLE.lock().unwrap_or_else(PoisonError::into_inner) {
            files.remove(&self.0);
        }
    }
}

/// The error of reading `file`, if it is one that can't be read.
pub(crate) fn strike(file: &File) -> io::Result<()> {
    let metadata = file.metadata()?;
    let struck = UNREADABLE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .is_some_and(|files| files.contains(&(metadata.dev(), metadata.ino())));
    if struck {
        return Err(io::Error::from_raw_os_error(libc::EIO));
    }
    Ok(())
}
