//! Carrying out a [`Job`]: the server's plan of file operations in one Media
//! library (ADR 0006). The protocol's [`jobs`](discurator_protocol::jobs)
//! module describes the operations; this is what each one does on disk.
//!
//! Every operation is checked before it touches anything:
//!
//! - **Its paths** go through [`LibraryRoots::check`] now, when it is
//!   carried out, not when the server planned it: a symlink may have been
//!   swapped in since, and the server isn't trusted to keep the Agent inside
//!   its roots anyway. The resolved path is the one worked on, by name: the
//!   file calls aren't anchored at the root (`openat`, `O_NOFOLLOW`), so a
//!   link swapped in during the operation itself, after the check, isn't
//!   caught. That needs a local writer racing the job, who could change the
//!   library's files anyway.
//! - **What it expects** ([`Expect`]): the file it reads must have the
//!   content the plan says, and a path it creates must be free. Otherwise it
//!   is [`OperationOutcome::Refused`], with nothing touched.
//!
//! Files are written beside where they go and renamed into place
//! ([`files`]), and hashed as read back. Writing tags or a cover must leave
//! the audio as it was: a new file whose audio hash differs is discarded,
//! and the operation is [`OperationOutcome::Corrupted`].
//!
//! `remove` is the one operation that deletes, and it is held to more than
//! the roots: only inside a library's trash, through real folders, never
//! following a link, and never into another filesystem ([`remove`]).
//!
//! A job stops at the first operation that isn't done, unless it only hashes
//! files ([`goes_on`]): a file the disk can't read doesn't keep the others
//! from being checked, and the job fails at its end, naming each (#1475). It
//! stops when it is cancelled too, between operations; but not between one
//! that was carried out and an `rmdir` after it, so that a folder it emptied
//! isn't left there (#1243).

// An operation that isn't done stops with its outcome as the `Err`
// (`Stopped`), which is what is reported: boxing it would only add an
// allocation to every refusal.
#![allow(clippy::result_large_err)]

use std::{
    fs, io,
    io::Write,
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

use discurator_protocol::{
    AgentMessage, AudioFormat, EntryKind, Expect, FileHashes, FileToRead, Job, JobOutcome,
    JobProgress, Operation, OperationOutcome, Replaced, ScanBatch, Sha256, Survey, SurveyEntry,
    jobs::{REMAINING_MAX, SURVEY_ENTRIES_MAX, TRASH_FOLDER, goes_on},
};

use crate::{
    check,
    databases::Databases,
    files::{self, TempFile},
    library_roots::{self, LibraryRoots},
    loudness,
    metadata_only::{self, Metadata},
    relay::Relay,
    scan, tags,
    threads::Threads,
};

/// Carry `job` out, reporting each operation's outcome as it ends, until
/// one isn't done, in a job that doesn't go on past it ([`goes_on`]), or
/// `cancel` is set.
pub fn run(
    roots: &LibraryRoots,
    job: &Job,
    cancel: &AtomicBool,
    report: impl FnMut(AgentMessage),
) -> JobOutcome {
    run_with(roots, None, job, cancel, report)
}

/// [`run`], looking discs up in `databases` for `check_rip` (which, without
/// them, finds both lookups failed). Called on a blocking thread of the
/// runtime the lookups run on.
pub fn run_with(
    roots: &LibraryRoots,
    databases: Option<&Databases>,
    job: &Job,
    cancel: &AtomicBool,
    report: impl FnMut(AgentMessage),
) -> JobOutcome {
    let context = Context {
        roots,
        databases,
        relay: None,
        spool: None,
        threads: Threads::default(),
    };
    run_in(&context, job, cancel, report)
}

/// What a job is carried out with, besides its operations.
pub struct Context<'a> {
    pub roots: &'a LibraryRoots,
    /// For `check_rip`'s lookups.
    pub databases: Option<&'a Databases>,
    /// The server's Transfer spool, for `upload` and `download`.
    pub relay: Option<&'a Relay>,
    /// The Agent's spool, where Rips for libraries elsewhere are staged:
    /// `upload` reads from it, and `clear_spool` empties a Rip's folder.
    pub spool: Option<&'a Path>,
    /// How many files a Scan reads, and `check_rip` decodes, at once.
    pub threads: Threads,
}

/// [`run`], with all of `context`. Called on a blocking thread of the
/// runtime the lookups and the relay run on.
pub fn run_in(
    context: &Context,
    job: &Job,
    cancel: &AtomicBool,
    mut report: impl FnMut(AgentMessage),
) -> JobOutcome {
    let roots = context.roots;
    let databases = context.databases;
    if let Some(index) = job
        .operations
        .iter()
        .position(|operation| *operation == Operation::Unknown)
    {
        return JobOutcome::Failed {
            message: format!(
                "operation {index} is of a kind this Agent doesn't know: upgrade the Agent"
            ),
        };
    }
    let goes_on = goes_on(&job.operations);
    // Why each that wasn't done wasn't, in a job that goes on past them.
    let mut failures: Vec<String> = Vec::new();
    // What each operation so far left, for `Expect::WrittenBy`.
    let mut left: Vec<Option<FileHashes>> = Vec::with_capacity(job.operations.len());
    for (index, operation) in job.operations.iter().enumerate() {
        // A stop waits for the folders the operation before it emptied:
        // nothing would come back for them once the files are in place.
        let clearing = index > 0 && matches!(operation, Operation::Rmdir { .. });
        if cancel.load(Ordering::Acquire) && !clearing {
            tracing::info!(job = %job.job_id, operation = index, "cancelled");
            return JobOutcome::Cancelled;
        }
        let outcome = match operation {
            // A scan sends what it finds as it goes, and can be stopped
            // part way.
            Operation::Scan {
                path,
                excluded,
                list_only,
                after,
            } => {
                let tree = scan::Tree {
                    path,
                    excluded,
                    after: after.as_deref(),
                };
                let outcome = if *list_only {
                    scan::list(roots, tree, cancel)
                } else {
                    scan::scan(roots, tree, context.threads, cancel, |files| {
                        report(AgentMessage::ScanFiles(ScanBatch {
                            job_id: job.job_id,
                            operation: index as u32,
                            files,
                        }))
                    })
                };
                if !outcome.is_done() && cancel.load(Ordering::Acquire) {
                    report(AgentMessage::JobProgress(JobProgress {
                        job_id: job.job_id,
                        operation: index as u32,
                        outcome,
                    }));
                    return JobOutcome::Cancelled;
                }
                outcome
            }
            Operation::CheckRip { files, toc } => check_rip(
                roots,
                files,
                toc.as_ref(),
                databases,
                context.threads,
                &left,
            )
            .unwrap_or_else(|stopped| stopped),
            Operation::Upload {
                path,
                expect,
                transfer_file,
                metadata_only,
            } => upload(context, path, expect, *transfer_file, *metadata_only, &left)
                .unwrap_or_else(|stopped| stopped),
            Operation::Download {
                transfer_file,
                to,
                sha256,
                replaces,
                metadata_only,
            } => download(
                context,
                *transfer_file,
                to,
                *sha256,
                replaces.as_ref(),
                *metadata_only,
                &left,
            )
            .unwrap_or_else(|stopped| stopped),
            Operation::ClearSpool { name, files } => {
                clear_spool(context, name, files).unwrap_or_else(|stopped| stopped)
            }
            Operation::Mkdir { path } => {
                respell(roots, &job.operations[..index], path);
                execute(roots, operation, &left)
            }
            _ => execute(roots, operation, &left),
        };
        tracing::info!(job = %job.job_id, operation = index, ?operation, ?outcome, "operation");
        left.push(match &outcome {
            OperationOutcome::Done { file, .. } => file.clone(),
            _ => None,
        });
        let failed = outcome.message().map(str::to_owned);
        report(AgentMessage::JobProgress(JobProgress {
            job_id: job.job_id,
            operation: index as u32,
            outcome,
        }));
        match failed {
            Some(message) if goes_on => failures.push(message),
            Some(message) => {
                return JobOutcome::Failed {
                    message: format!("operation {index} ({}): {message}", kind(operation)),
                };
            }
            None => {}
        }
    }
    if failures.is_empty() {
        JobOutcome::Succeeded
    } else {
        JobOutcome::Failed {
            message: not_checked(&failures, job.operations.len()),
        }
    }
}

/// How many of the files that couldn't be checked a job's message names. The
/// server keeps 2 KiB of it, and each operation's outcome says the same.
const NAMED_MAX: usize = 10;

/// Why a job that checked `total` files failed: `failures` says of each that
/// couldn't be checked which it was and why.
fn not_checked(failures: &[String], total: usize) -> String {
    let mut message = format!(
        "{} of {total} files couldn't be checked: {}",
        failures.len(),
        failures[..failures.len().min(NAMED_MAX)].join("; ")
    );
    if failures.len() > NAMED_MAX {
        message.push_str(&format!("; and {} more", failures.len() - NAMED_MAX));
    }
    message
}

/// The operation's `op`, for messages.
fn kind(operation: &Operation) -> &'static str {
    match operation {
        Operation::Mkdir { .. } => "mkdir",
        Operation::Move { .. } => "move",
        Operation::WriteTags { .. } => "write_tags",
        Operation::EmbedCover { .. } => "embed_cover",
        Operation::WriteSidecar { .. } => "write_sidecar",
        Operation::Trash { .. } => "trash",
        Operation::Rmdir { .. } => "rmdir",
        Operation::Hash { .. } => "hash",
        Operation::Survey { .. } => "survey",
        Operation::Copy { .. } => "copy",
        Operation::PlaceCopy { .. } => "place_copy",
        Operation::Upload { .. } => "upload",
        Operation::Download { .. } => "download",
        Operation::ClearSpool { .. } => "clear_spool",
        Operation::DiscardPart { .. } => "discard_part",
        Operation::MeasureLoudness { .. } => "measure_loudness",
        Operation::Remove { .. } => "remove",
        Operation::Scan { .. } => "scan",
        Operation::CheckRip { .. } => "check_rip",
        Operation::Unknown => "unknown",
    }
}

/// An operation that didn't get done, as its outcome.
type Stopped = OperationOutcome;

/// Carry out one operation. `left` is what the earlier ones left.
pub fn execute(
    roots: &LibraryRoots,
    operation: &Operation,
    left: &[Option<FileHashes>],
) -> OperationOutcome {
    let carried_out = match operation {
        Operation::Mkdir { path } => mkdir(roots, path),
        Operation::Move { from, to, expect } => move_file(roots, from, to, expect, left),
        Operation::Trash { path, to, expect } => move_file(roots, path, to, expect, left),
        Operation::WriteTags {
            path,
            expect,
            set,
            remove,
        } => rewrite_audio(roots, path, expect, left, |file, format| {
            tags::write_tags(file, format, set, remove)
        }),
        Operation::EmbedCover {
            path,
            expect,
            image,
            mime_type,
        } => rewrite_audio(roots, path, expect, left, |file, format| {
            tags::embed_cover(file, format, image.bytes(), mime_type)
        }),
        Operation::WriteSidecar {
            path,
            content,
            replaces,
        } => write_sidecar(roots, path, content.bytes(), replaces.as_ref(), left),
        Operation::Rmdir { path } => rmdir(roots, path),
        Operation::Hash { path } => hash(roots, path),
        Operation::Survey { path, known } => survey(roots, path, known),
        Operation::Copy { from, to, expect } => copy_file(roots, from, to, expect, left),
        Operation::PlaceCopy {
            from,
            to,
            expect,
            replaces,
        } => place_copy(roots, from, to, expect, replaces.as_ref(), left),
        Operation::Upload { .. } | Operation::Download { .. } | Operation::ClearSpool { .. } => {
            Err(refused("a Transfer's operation runs only as part of a job"))
        }
        Operation::DiscardPart { transfer_file, to } => discard_part(roots, *transfer_file, to),
        Operation::MeasureLoudness { files } => measure_loudness(roots, files, left),
        Operation::Remove { path } => remove(roots, path),
        Operation::Scan { .. } => Err(refused("a scan runs only as part of a job")),
        Operation::CheckRip { files, toc } => {
            check_rip(roots, files, toc.as_ref(), None, Threads::default(), left)
        }
        Operation::Unknown => Err(refused("an operation this Agent doesn't know")),
    };
    carried_out.unwrap_or_else(|stopped| stopped)
}

fn mkdir(roots: &LibraryRoots, path: &str) -> Result<OperationOutcome, Stopped> {
    let resolved = allowed(roots, path)?;
    if resolved.is_dir() {
        return Ok(OperationOutcome::noted("already there"));
    }
    fs::create_dir_all(&resolved).map_err(|error| {
        match library_roots::in_the_way(Path::new(path)) {
            Some(why) => refused(why),
            None => failed(format!("couldn't make {path}"), error),
        }
    })?;
    files::sync_folder(&resolved);
    Ok(OperationOutcome::done(None))
}

/// Give the folders of `path` that `before`, the job's operations so far,
/// was to remove under another case the case they have in `path`, where they
/// are still there. On a disk that ignores case (macOS, exFAT, a Windows
/// share), a folder that other files are in isn't removed, and making it
/// again finds it there under its old name (#1362).
///
/// Only those: a folder that merely is there under another case keeps it,
/// since something else named it. One that can't be renamed keeps it too, and
/// the files go into it all the same.
fn respell(roots: &LibraryRoots, before: &[Operation], path: &str) {
    let mut folders: Vec<&Path> = Path::new(path).ancestors().collect();
    // The outermost first: the ones inside it are looked for in it.
    folders.reverse();
    for folder in folders {
        let (Some(parent), Some(name)) = (
            folder.parent().and_then(Path::to_str),
            folder.file_name().and_then(|name| name.to_str()),
        ) else {
            continue;
        };
        let lower = folder.to_string_lossy().to_lowercase();
        let Some(old) = before.iter().find_map(|operation| match operation {
            Operation::Rmdir { path } if path.to_lowercase() == lower => Path::new(path)
                .file_name()
                .and_then(|old| old.to_str())
                .filter(|old| *old != name),
            _ => None,
        }) else {
            continue;
        };
        // A folder in a root, so never a root itself.
        let Ok(parent) = allowed(roots, parent) else {
            continue;
        };
        let (from, to) = (parent.join(old), parent.join(name));
        // Two names of one folder, or a disk that tells case apart.
        let is_one = match (fs::symlink_metadata(&from), fs::symlink_metadata(&to)) {
            (Ok(from), Ok(to)) => from.is_dir() && (from.dev(), from.ino()) == (to.dev(), to.ino()),
            _ => false,
        };
        if !is_one {
            continue;
        }
        match fs::rename(&from, &to) {
            Ok(()) => files::sync_folder(&to),
            Err(error) => {
                tracing::warn!(from = %from.display(), to = %to.display(), %error,
                    "couldn't change the case of a folder's name");
            }
        }
    }
}

/// A move, or a move into the trash.
fn move_file(
    roots: &LibraryRoots,
    from: &str,
    to: &str,
    expect: &Expect,
    left: &[Option<FileHashes>],
) -> Result<OperationOutcome, Stopped> {
    let source = allowed(roots, from)?;
    let target = allowed(roots, to)?;
    let file = expected(&source, from, expect, left)?;
    folder_of(&target, to)?;
    free(&target, to)?;
    match files::rename_new(&source, &target) {
        Ok(()) => {
            files::sync_folder(&target);
            files::sync_folder(&source);
            Ok(OperationOutcome::done(Some(file)))
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            Err(refused(format!("something is already at {to}")))
        }
        // Another filesystem under the root (a mount point): copy, check,
        // and only then remove the original.
        Err(error) if error.kind() == io::ErrorKind::CrossesDevices => {
            let folder = target.parent().expect("checked to have one");
            let mut copy = TempFile::copy_of(&source, folder)
                .map_err(|error| failed(format!("couldn't copy {from} to {to}"), error))?;
            let copied = copy
                .finish()
                .map_err(|error| failed(format!("couldn't copy {from} to {to}"), error))?;
            if copied.sha256 != file.sha256 {
                return Err(OperationOutcome::Failed {
                    message: format!("the copy of {from} at {to} doesn't match it"),
                });
            }
            copy.place_new(&target)
                .map_err(|error| match error.kind() {
                    io::ErrorKind::AlreadyExists => {
                        refused(format!("something is already at {to}"))
                    }
                    _ => failed(format!("couldn't move {from} to {to}"), error),
                })?;
            fs::remove_file(&source).map_err(|error| {
                failed(
                    format!("copied {from} to {to}, but couldn't remove it"),
                    error,
                )
            })?;
            Ok(OperationOutcome::done(Some(copied)))
        }
        Err(error) => Err(failed(format!("couldn't move {from} to {to}"), error)),
    }
}

/// A copy of a file where nothing is: a hard link on one filesystem,
/// otherwise a copy whose hash is checked.
fn copy_file(
    roots: &LibraryRoots,
    from: &str,
    to: &str,
    expect: &Expect,
    left: &[Option<FileHashes>],
) -> Result<OperationOutcome, Stopped> {
    let source = allowed(roots, from)?;
    let target = allowed(roots, to)?;
    let file = expected(&source, from, expect, left)?;
    let folder = folder_of(&target, to)?.to_owned();
    if let Some(there) = already_there(&target, to, file.sha256)? {
        return Ok(OperationOutcome::done(Some(there)));
    }
    match fs::hard_link(&source, &target) {
        Ok(()) => {
            files::sync_folder(&target);
            return Ok(OperationOutcome::done(Some(file)));
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            return Err(refused(format!("something is already at {to}")));
        }
        // Another filesystem, or one without hard links: copy it.
        Err(_) => {}
    }
    let mut copy = TempFile::copy_of(&source, &folder)
        .map_err(|error| failed(format!("couldn't copy {from} to {to}"), error))?;
    let copied = copy
        .finish()
        .map_err(|error| failed(format!("couldn't copy {from} to {to}"), error))?;
    if copied.sha256 != file.sha256 {
        return Err(OperationOutcome::Failed {
            message: format!("the copy of {from} at {to} doesn't match it"),
        });
    }
    copy.place_new(&target)
        .map_err(|error| match error.kind() {
            io::ErrorKind::AlreadyExists => refused(format!("something is already at {to}")),
            _ => failed(format!("couldn't copy {from} to {to}"), error),
        })?;
    Ok(OperationOutcome::done(Some(copied)))
}

/// A copy of `from` at `to` with data of its own, in place of what
/// `replaces` says is there, if anything is ([`Operation::PlaceCopy`]).
fn place_copy(
    roots: &LibraryRoots,
    from: &str,
    to: &str,
    expect: &Expect,
    replaces: Option<&Replaced>,
    left: &[Option<FileHashes>],
) -> Result<OperationOutcome, Stopped> {
    let source = allowed(roots, from)?;
    let target = allowed(roots, to)?;
    let sha256 = wanted(from, expect, left)?;
    folder_of(&target, to)?;
    let old = match at_target(&target, to, sha256, replaces, left)? {
        AtTarget::Nothing => None,
        AtTarget::Old(old, keep) => Some((old, keep)),
        AtTarget::Other(_) => return Err(in_the_way(to)),
        AtTarget::Done(hashes) => {
            // Another name of the source's own data is no copy of it: the
            // same bytes go over it.
            let same = |path: &Path| fs::metadata(path).ok().map(|it| (it.dev(), it.ino()));
            if same(&source).is_none() || same(&source) != same(&target) {
                return Ok(OperationOutcome::done(Some(hashes)));
            }
            Some((hashes, None))
        }
    };
    let couldnt = |error| failed(format!("couldn't copy {from} to {to}"), error);
    let mut copy = TempFile::copied_for(&source, &target).map_err(|error| {
        match fs::symlink_metadata(&source) {
            Err(missing) if missing.kind() == io::ErrorKind::NotFound => {
                refused(format!("{from} isn't there"))
            }
            _ => couldnt(error),
        }
    })?;
    let copied = copy.finish().map_err(couldnt)?;
    if copied.sha256 != sha256 {
        // A source that isn't what the plan expects says so; otherwise the
        // copying went wrong.
        expected(&source, from, expect, left)?;
        return Err(OperationOutcome::Failed {
            message: format!("the copy of {from} at {to} doesn't match it"),
        });
    }
    let Some((old, keep)) = old else {
        copy.place_new(&target)
            .map_err(|error| match error.kind() {
                io::ErrorKind::AlreadyExists => refused(format!("something is already at {to}")),
                _ => couldnt(error),
            })?;
        return Ok(OperationOutcome::done(Some(copied)));
    };
    make_way(roots, &target, to, &old, keep, &copied)?;
    copy.place_over(&target).map_err(couldnt)?;
    Ok(OperationOutcome::done(Some(copied)))
}

/// What is where a Mirror's file goes.
enum AtTarget<'a> {
    Nothing,
    /// The file itself: an earlier try put it there.
    Done(FileHashes),
    /// The file it replaces, and where to keep that.
    Old(FileHashes, Option<&'a str>),
    /// Another file.
    Other(FileHashes),
}

/// What is at `target` (shown as `path`), where the file with the hash
/// `sha256` goes in place of what `replaces` says is there. What isn't a file
/// is a refusal.
fn at_target<'a>(
    target: &Path,
    path: &str,
    sha256: Sha256,
    replaces: Option<&'a Replaced>,
    left: &[Option<FileHashes>],
) -> Result<AtTarget<'a>, Stopped> {
    match fs::symlink_metadata(target) {
        Ok(metadata) if metadata.is_file() => {}
        Ok(_) => return Err(refused(format!("something is already at {path}"))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(AtTarget::Nothing),
        Err(error) => return Err(failed(format!("couldn't look at {path}"), error)),
    }
    let hashes =
        files::hash(target).map_err(|error| failed(format!("couldn't read {path}"), error))?;
    if hashes.sha256 == sha256 {
        return Ok(AtTarget::Done(hashes));
    }
    let replaced = replaces.filter(|replaced| {
        wanted(path, &replaced.expect, left).is_ok_and(|old| old == hashes.sha256)
    });
    Ok(match replaced {
        Some(replaced) => AtTarget::Old(hashes, replaced.keep.as_deref()),
        None => AtTarget::Other(hashes),
    })
}

/// Another file than what goes to `path` replaces is there.
fn in_the_way(path: &str) -> Stopped {
    refused(format!("something else is already at {path}"))
}

/// Before `new` goes over the file `old` at `target` (shown as `path`): put
/// that in the trash at `keep`, if the plan says where. A file with other
/// audio is never lost for want of that.
fn make_way(
    roots: &LibraryRoots,
    target: &Path,
    path: &str,
    old: &FileHashes,
    keep: Option<&str>,
    new: &FileHashes,
) -> Result<(), Stopped> {
    match keep {
        Some(keep) => keep_replaced(roots, target, path, keep, old.sha256),
        None if old.audio_sha256.is_some() && old.audio_sha256 != new.audio_sha256 => {
            Err(refused(format!(
                "{path} has other audio than what would replace it, and the plan doesn't keep it"
            )))
        }
        None => Ok(()),
    }
}

/// Put the file at `target` (shown as `path`), whose hash is `sha256`, in
/// the trash at `keep` as well, before another takes its name: as a second
/// name where the filesystem has them, which becomes its only one then, and
/// as a checked copy elsewhere. The same file already there is done: an
/// earlier try stopped after this.
fn keep_replaced(
    roots: &LibraryRoots,
    target: &Path,
    path: &str,
    keep: &str,
    sha256: Sha256,
) -> Result<(), Stopped> {
    let kept = allowed(roots, keep)?;
    folder_of(&kept, keep)?;
    if already_there(&kept, keep, sha256)?.is_some() {
        return Ok(());
    }
    let couldnt = |error| failed(format!("couldn't keep {path} at {keep}"), error);
    if fs::hard_link(target, &kept).is_ok() {
        files::sync_folder(&kept);
        return Ok(());
    }
    let mut copy = TempFile::copied_for(target, &kept).map_err(couldnt)?;
    if copy.finish().map_err(couldnt)?.sha256 != sha256 {
        return Err(OperationOutcome::Failed {
            message: format!("the copy of {path} at {keep} doesn't match it"),
        });
    }
    copy.place_new(&kept).map_err(couldnt)
}

/// The file at `target` (shown as `path`), if it is already the one a copy
/// or a fetch puts there (an earlier one did, and its outcome was lost);
/// `None` if nothing is there. Anything else there is a refusal.
fn already_there(target: &Path, path: &str, sha256: Sha256) -> Result<Option<FileHashes>, Stopped> {
    match fs::symlink_metadata(target) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(failed(format!("couldn't look at {path}"), error)),
        Ok(metadata) if metadata.is_file() => {
            let hashes = files::hash(target)
                .map_err(|error| failed(format!("couldn't read {path}"), error))?;
            if hashes.sha256 == sha256 {
                Ok(Some(hashes))
            } else {
                Err(refused(format!("something else is already at {path}")))
            }
        }
        Ok(_) => Err(refused(format!("something is already at {path}"))),
    }
}

/// `path`, resolved, if it is in the allowed roots, or in the Agent's
/// spool through plain levels.
fn readable(context: &Context, path: &str) -> Result<PathBuf, Stopped> {
    if let Some(spool) = context.spool
        && let Some(inside) = path.strip_prefix(&format!("{}/", spool.display()))
    {
        if inside
            .split('/')
            .any(|level| level.is_empty() || level == "." || level == "..")
        {
            return Err(refused(format!("{path} isn't a plain path in the spool")));
        }
        let resolved = spool.join(inside);
        match fs::symlink_metadata(&resolved) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(refused(format!("{path} is a symbolic link")));
            }
            _ => return Ok(resolved),
        }
    }
    allowed(context.roots, path)
}

/// A `metadata_only` operation that can't be done, and changed nothing: the
/// whole file is to be sent. `there` is what is at its destination, if that
/// is another file than the plan says.
fn whole_instead(there: Option<FileHashes>, why: impl Into<String>) -> OperationOutcome {
    let mut outcome = OperationOutcome::done(there);
    if let OperationOutcome::Done { note, .. } = &mut outcome {
        *note = Some(why.into());
    }
    outcome
}

/// Send the file at `path` to the server's spool, from what it has on: the
/// whole of it, or with `metadata_only` what of it isn't audio.
fn upload(
    context: &Context,
    path: &str,
    expect: &Expect,
    transfer_file: i64,
    metadata_only: bool,
    left: &[Option<FileHashes>],
) -> Result<OperationOutcome, Stopped> {
    let relay = context
        .relay
        .ok_or_else(|| refused("this Agent can't reach a Transfer's spool"))?;
    let resolved = readable(context, path)?;
    let file = expected(&resolved, path, expect, left)?;
    let runtime = tokio::runtime::Handle::current();
    let mut state = runtime
        .block_on(relay.state(transfer_file))
        .map_err(|message| OperationOutcome::Failed { message })?;
    let unreadable = |error| failed(format!("couldn't read {path}"), error);
    let mut source = if metadata_only {
        match Metadata::of(&resolved).map_err(unreadable)? {
            Some(metadata) if metadata.size() == state.size => Sent::Metadata(metadata),
            Some(metadata) => {
                return Ok(whole_instead(
                    None,
                    format!(
                        "{path} without its audio is {} bytes, not {}",
                        metadata.size(),
                        state.size
                    ),
                ));
            }
            None => {
                return Ok(whole_instead(
                    None,
                    format!("the audio of {path} isn't in one piece"),
                ));
            }
        }
    } else if state.size != file.size {
        return Err(refused(format!(
            "{path} is {} bytes, and the Transfer expects {}",
            file.size, state.size
        )));
    } else {
        Sent::Whole(fs::File::open(&resolved).map_err(unreadable)?)
    };
    let mut piece = vec![0; discurator_protocol::jobs::TRANSFER_PIECE_BYTES];
    while !state.complete {
        if state.received > state.size {
            return Err(OperationOutcome::Failed {
                message: format!("the server says it has more of {path} than there is"),
            });
        }
        let mut filled = 0;
        while filled < piece.len() {
            let read = source
                .read_at(state.received + filled as u64, &mut piece[filled..])
                .map_err(unreadable)?;
            if read == 0 {
                break;
            }
            filled += read;
        }
        let offset = state.received;
        state = runtime
            .block_on(relay.put(transfer_file, offset, piece[..filled].to_vec()))
            .map_err(|message| OperationOutcome::Failed { message })?;
        if filled == 0 && !state.complete {
            return Err(OperationOutcome::Failed {
                message: format!("sent all of {path}, and the server doesn't have it all"),
            });
        }
    }
    Ok(OperationOutcome::done(Some(file)))
}

/// What is sent of a file.
enum Sent {
    Whole(fs::File),
    Metadata(Metadata),
}

impl Sent {
    fn read_at(&mut self, offset: u64, buffer: &mut [u8]) -> io::Result<usize> {
        use std::io::{Read, Seek, SeekFrom};
        match self {
            Self::Whole(file) => {
                file.seek(SeekFrom::Start(offset))?;
                file.read(buffer)
            }
            Self::Metadata(metadata) => metadata.read_at(offset, buffer),
        }
    }
}

/// Fetch a Transfer's file from the server's spool to `to`, carrying on
/// from what an earlier fetch left beside it. With `metadata_only`, what
/// comes is put around the audio of the file at `to`.
fn download(
    context: &Context,
    transfer_file: i64,
    to: &str,
    sha256: Sha256,
    replaces: Option<&Replaced>,
    metadata_only: bool,
    left: &[Option<FileHashes>],
) -> Result<OperationOutcome, Stopped> {
    let relay = context
        .relay
        .ok_or_else(|| refused("this Agent can't reach a Transfer's spool"))?;
    let target = allowed(context.roots, to)?;
    let part = part_of(folder_of(&target, to)?, transfer_file);
    // What an earlier fetch left is of no use once this one isn't to go on.
    let without = |outcome| {
        let _ = remove_part(&part);
        Ok(outcome)
    };
    match at_target(&target, to, sha256, replaces, left)? {
        AtTarget::Done(there) => return without(OperationOutcome::done(Some(there))),
        AtTarget::Other(there) if metadata_only => {
            return without(whole_instead(Some(there), changed_there(to)));
        }
        AtTarget::Other(_) => return Err(in_the_way(to)),
        AtTarget::Nothing if metadata_only => {
            return without(whole_instead(None, format!("nothing is at {to}")));
        }
        AtTarget::Nothing | AtTarget::Old(..) => {}
    }
    let runtime = tokio::runtime::Handle::current();
    let state = runtime
        .block_on(relay.state(transfer_file))
        .map_err(|message| OperationOutcome::Failed { message })?;
    if !state.complete {
        return Err(OperationOutcome::Failed {
            message: format!("the server doesn't have all of the file for {to} yet"),
        });
    }
    let mut have = match fs::symlink_metadata(&part) {
        Ok(metadata) if metadata.is_file() => metadata.len(),
        Ok(_) => {
            return Err(refused(format!(
                "something that isn't a file is at {}",
                part.display()
            )));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => 0,
        Err(error) => {
            return Err(failed(
                format!("couldn't look at {}", part.display()),
                error,
            ));
        }
    };
    if have > state.size {
        fs::remove_file(&part)
            .map_err(|error| failed("couldn't start the fetch again".to_owned(), error))?;
        have = 0;
    }
    if have < state.size {
        let mut out = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&part)
            .map_err(|error| failed(format!("couldn't write {}", part.display()), error))?;
        let fetched: Result<(), Stopped> = runtime.block_on(async {
            let mut response = relay
                .fetch(transfer_file, have)
                .await
                .map_err(|message| OperationOutcome::Failed { message })?;
            while let Some(chunk) =
                response
                    .chunk()
                    .await
                    .map_err(|error| OperationOutcome::Failed {
                        message: format!("the fetch for {to} stopped: {error}"),
                    })?
            {
                out.write_all(&chunk)
                    .map_err(|error| failed(format!("couldn't write {}", part.display()), error))?;
            }
            Ok(())
        });
        fetched?;
        out.sync_all()
            .map_err(|error| failed(format!("couldn't write {}", part.display()), error))?;
    }
    if metadata_only {
        return put_around(context.roots, &part, &target, to, sha256, replaces, left);
    }
    let hashes = files::hash(&part)
        .map_err(|error| failed(format!("couldn't read {}", part.display()), error))?;
    if hashes.sha256 != sha256 {
        let _ = fs::remove_file(&part);
        return Err(OperationOutcome::Failed {
            message: format!(
                "the file fetched for {to} isn't the one sent (SHA-256 {}, not {sha256}): it is \
                 fetched again from the start next time",
                hashes.sha256
            ),
        });
    }
    // A fetch can take hours: what is there is looked at again before it goes.
    let placed = match at_target(&target, to, sha256, replaces, left)? {
        AtTarget::Old(old, keep) => {
            make_way(context.roots, &target, to, &old, keep, &hashes)?;
            fs::rename(&part, &target)
        }
        AtTarget::Nothing => files::rename_new(&part, &target),
        AtTarget::Other(_) => return Err(in_the_way(to)),
        AtTarget::Done(there) => {
            let _ = fs::remove_file(&part);
            return Ok(OperationOutcome::done(Some(there)));
        }
    };
    placed.map_err(|error| match error.kind() {
        io::ErrorKind::AlreadyExists => refused(format!("something is already at {to}")),
        _ => failed(format!("couldn't put the file at {to}"), error),
    })?;
    files::sync_folder(&target);
    Ok(OperationOutcome::done(Some(hashes)))
}

/// Where a fetch of the Transfer file `transfer_file` puts what has come so
/// far of a file that goes in `folder`.
fn part_of(folder: &Path, transfer_file: i64) -> PathBuf {
    folder.join(format!(".dsc-transfer-{transfer_file}.part"))
}

/// Remove the file `part`, if it is there and a file: whether it was.
fn remove_part(part: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(part) {
        Ok(metadata) if metadata.is_file() => fs::remove_file(part).map(|()| true),
        Ok(_) => Ok(false),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// Remove what a fetch of the Transfer file `transfer_file` to `to` left
/// beside it, which nothing carries on from any more.
fn discard_part(
    roots: &LibraryRoots,
    transfer_file: i64,
    to: &str,
) -> Result<OperationOutcome, Stopped> {
    let target = allowed(roots, to)?;
    let folder = target
        .parent()
        .ok_or_else(|| refused(format!("{to} has no folder")))?;
    let part = part_of(folder, transfer_file);
    match remove_part(&part) {
        Ok(true) => {
            files::sync_folder(&part);
            Ok(OperationOutcome::done(None))
        }
        Ok(false) => Ok(OperationOutcome::noted("nothing there")),
        Err(error) => Err(failed(format!("couldn't remove {}", part.display()), error)),
    }
}

fn changed_there(to: &str) -> String {
    format!("{to} isn't the file it was here")
}

/// Put the metadata at `part` around the audio of the file at `target` (shown
/// as `to`), and the result in its place, if it is the file `sha256` says.
fn put_around(
    roots: &LibraryRoots,
    part: &Path,
    target: &Path,
    to: &str,
    sha256: Sha256,
    replaces: Option<&Replaced>,
    left: &[Option<FileHashes>],
) -> Result<OperationOutcome, Stopped> {
    let couldnt = |error| failed(format!("couldn't put {to} together"), error);
    let made = metadata_only::around(part, target).map_err(couldnt)?;
    let made = match made {
        Ok(mut new) => {
            let hashes = new.finish().map_err(couldnt)?;
            if hashes.sha256 == sha256 {
                Ok((new, hashes))
            } else {
                Err("the new tags or cover around the audio here don't make the source's file")
            }
        }
        Err(why) => Err(why),
    };
    // Of no more use, whichever way it went.
    let _ = fs::remove_file(part);
    // What is there is looked at again before it goes.
    let there = at_target(target, to, sha256, replaces, left)?;
    let (new, hashes) = match (made, &there) {
        (_, AtTarget::Other(other)) => {
            return Ok(whole_instead(Some(other.clone()), changed_there(to)));
        }
        (Err(why), _) => return Ok(whole_instead(None, format!("{to}: {why}"))),
        (Ok(made), _) => made,
    };
    match there {
        AtTarget::Old(old, keep) => {
            make_way(roots, target, to, &old, keep, &hashes)?;
            new.place_over(target).map_err(couldnt)?;
        }
        AtTarget::Done(there) => return Ok(OperationOutcome::done(Some(there))),
        AtTarget::Nothing | AtTarget::Other(_) => {
            return Ok(whole_instead(
                None,
                format!("nothing is at {to} any longer"),
            ));
        }
    }
    Ok(OperationOutcome::done(Some(hashes)))
}

/// Remove a Rip's folder from the spool, once every file in it is one of
/// `files` as they were sent.
fn clear_spool(
    context: &Context,
    name: &str,
    files: &[discurator_protocol::SpooledFile],
) -> Result<OperationOutcome, Stopped> {
    let spool = context
        .spool
        .ok_or_else(|| refused("this Agent has no spool"))?;
    if name.is_empty() || name.contains('/') || name == "." || name == ".." {
        return Err(refused(format!("{name:?} isn't a folder of the spool")));
    }
    let folder = spool.join(name);
    match fs::symlink_metadata(&folder) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => return Err(refused(format!("{name} in the spool isn't a folder"))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(OperationOutcome::noted("not there"));
        }
        Err(error) => return Err(failed(format!("couldn't look at {name}"), error)),
    }
    let mut found = Vec::new();
    for entry in
        fs::read_dir(&folder).map_err(|error| failed(format!("couldn't list {name}"), error))?
    {
        let entry = entry.map_err(|error| failed(format!("couldn't list {name}"), error))?;
        let file_name = entry.file_name().to_string_lossy().into_owned();
        let Some(named) = files.iter().find(|file| file.file == file_name) else {
            return Err(refused(format!(
                "{name}/{file_name} isn't one of the Rip's files"
            )));
        };
        let metadata = fs::symlink_metadata(entry.path())
            .map_err(|error| failed(format!("couldn't look at {name}/{file_name}"), error))?;
        if !metadata.is_file() {
            return Err(refused(format!("{name}/{file_name} isn't a file")));
        }
        let hashes = files::hash(&entry.path())
            .map_err(|error| failed(format!("couldn't read {name}/{file_name}"), error))?;
        if hashes.sha256 != named.sha256 {
            return Err(refused(format!(
                "{name}/{file_name} changed since it was sent"
            )));
        }
        found.push(entry.path());
    }
    for path in found {
        fs::remove_file(&path)
            .map_err(|error| failed(format!("couldn't remove {}", path.display()), error))?;
    }
    fs::remove_dir(&folder).map_err(|error| failed(format!("couldn't remove {name}"), error))?;
    Ok(OperationOutcome::done(None))
}

/// Write tags or a cover: change a copy of the audio file at `path` with
/// `change`, check its audio, and rename it over the original. A file in a
/// format the Agent doesn't tag (kept as it is) is refused.
fn rewrite_audio(
    roots: &LibraryRoots,
    path: &str,
    expect: &Expect,
    left: &[Option<FileHashes>],
    change: impl FnOnce(&mut fs::File, AudioFormat) -> Result<(), String>,
) -> Result<OperationOutcome, Stopped> {
    let resolved = allowed(roots, path)?;
    let before = expected(&resolved, path, expect, left)?;
    let (Some(audio), Some(format)) = (before.audio_sha256, before.format) else {
        return Err(refused(format!(
            "{path} isn't in a format this Agent tags (FLAC, MP3, MP4, Ogg Vorbis, Opus)"
        )));
    };
    replace_checked(&resolved, path, audio, |file| change(file, format))
}

/// Change a copy of the FLAC file at `resolved`, whose audio hash is
/// `audio`, and replace it with the copy if its audio is still the same.
fn replace_checked(
    resolved: &Path,
    path: &str,
    audio: discurator_protocol::Sha256,
    change: impl FnOnce(&mut fs::File) -> Result<(), String>,
) -> Result<OperationOutcome, Stopped> {
    let folder = resolved.parent().expect("a file is in a folder");
    let mut copy = TempFile::copy_of(resolved, folder)
        .map_err(|error| failed(format!("couldn't copy {path} to rewrite it"), error))?;
    change(&mut copy.file).map_err(|message| OperationOutcome::Failed {
        message: format!("{path}: {message}"),
    })?;
    let after = copy
        .finish()
        .map_err(|error| failed(format!("couldn't write {path}"), error))?;
    if after.audio_sha256 != Some(audio) {
        let message = match after.audio_sha256 {
            Some(_) => format!("rewriting {path} changed its audio; it was left as it was"),
            None => format!(
                "rewriting {path} left it no longer a file whose audio can be found; it was left \
                 as it was"
            ),
        };
        return Err(OperationOutcome::Corrupted {
            message,
            expected: audio,
            found: after.audio_sha256.unwrap_or(after.sha256),
        });
    }
    copy.place_over(resolved)
        .map_err(|error| failed(format!("couldn't replace {path}"), error))?;
    Ok(OperationOutcome::done(Some(after)))
}

fn write_sidecar(
    roots: &LibraryRoots,
    path: &str,
    content: &[u8],
    replaces: Option<&Expect>,
    left: &[Option<FileHashes>],
) -> Result<OperationOutcome, Stopped> {
    let resolved = allowed(roots, path)?;
    let folder = folder_of(&resolved, path)?;
    match replaces {
        None => free(&resolved, path)?,
        Some(expect) => {
            expected(&resolved, path, expect, left)?;
        }
    }
    let written = || -> io::Result<(TempFile, FileHashes)> {
        let mut temp = TempFile::create_in(folder)?;
        temp.file.write_all(content)?;
        let hashes = temp.finish()?;
        Ok((temp, hashes))
    };
    let (temp, hashes) =
        written().map_err(|error| failed(format!("couldn't write {path}"), error))?;
    let placed = match replaces {
        None => temp.place_new(&resolved),
        Some(_) => temp.place_over(&resolved),
    };
    placed.map_err(|error| match error.kind() {
        io::ErrorKind::AlreadyExists => refused(format!("something is already at {path}")),
        _ => failed(format!("couldn't write {path}"), error),
    })?;
    Ok(OperationOutcome::done(Some(hashes)))
}

fn rmdir(roots: &LibraryRoots, path: &str) -> Result<OperationOutcome, Stopped> {
    let resolved = allowed(roots, path)?;
    match fs::symlink_metadata(&resolved) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => return Err(refused(format!("{path} isn't a directory"))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(OperationOutcome::noted("not there"));
        }
        Err(error) => return Err(failed(format!("couldn't look at {path}"), error)),
    }
    match fs::remove_dir(&resolved) {
        Ok(()) => {
            files::sync_folder(&resolved);
            Ok(OperationOutcome::done(None))
        }
        Err(error) if error.kind() == io::ErrorKind::DirectoryNotEmpty => {
            // What kept it, so the job's results say what was left where.
            let mut names: Vec<String> = fs::read_dir(&resolved)
                .map(|entries| {
                    entries
                        .filter_map(Result::ok)
                        .map(|entry| entry.file_name().to_string_lossy().into_owned())
                        .collect()
                })
                .unwrap_or_default();
            names.sort();
            let all = names.len();
            names.truncate(REMAINING_MAX);
            let note = if all > REMAINING_MAX {
                format!("not empty, so kept: {all} things are still in it")
            } else {
                "not empty, so kept".to_owned()
            };
            Ok(OperationOutcome::kept(note, names))
        }
        Err(error) => Err(failed(format!("couldn't remove {path}"), error)),
    }
}

/// Everything under the folder `path` but the files `known`: each file with
/// its hashes, anything else (links, never followed) without, in name
/// order, at most [`SURVEY_ENTRIES_MAX`].
fn survey(roots: &LibraryRoots, path: &str, known: &[String]) -> Result<OperationOutcome, Stopped> {
    let resolved = allowed(roots, path)?;
    match fs::symlink_metadata(&resolved) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => return Err(refused(format!("{path} isn't a directory"))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(OperationOutcome::surveyed(
                Survey::default(),
                Some("nothing there".to_owned()),
            ));
        }
        Err(error) => return Err(failed(format!("couldn't look at {path}"), error)),
    }
    let known: std::collections::HashSet<&str> = known.iter().map(String::as_str).collect();
    let mut survey = Survey::default();
    let shown = path.trim_end_matches('/');
    let mut folders = vec![(resolved, shown.to_owned())];
    // Depth first, in name order, so the listing reads as a tree.
    while let Some((folder, shown)) = folders.pop() {
        let mut entries: Vec<(String, fs::DirEntry)> = fs::read_dir(&folder)
            .map_err(|error| failed(format!("couldn't list {shown}"), error))?
            .filter_map(Result::ok)
            .map(|entry| (entry.file_name().to_string_lossy().into_owned(), entry))
            .collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        let mut below = Vec::new();
        for (name, entry) in entries {
            let at = format!("{shown}/{name}");
            let file_type = entry
                .file_type()
                .map_err(|error| failed(format!("couldn't look at {at}"), error))?;
            if file_type.is_dir() {
                below.push((entry.path(), at));
                continue;
            }
            if known.contains(at.as_str()) {
                continue;
            }
            if survey.entries.len() == SURVEY_ENTRIES_MAX {
                survey.truncated = true;
                return Ok(OperationOutcome::surveyed(survey, None));
            }
            let (kind, hashes) = if file_type.is_file() {
                (EntryKind::File, files::hash(&entry.path()).ok())
            } else if file_type.is_symlink() {
                (EntryKind::Link, None)
            } else {
                (EntryKind::Other, None)
            };
            survey.entries.push(SurveyEntry {
                path: at,
                kind,
                hashes,
            });
        }
        folders.extend(below.into_iter().rev());
    }
    Ok(OperationOutcome::surveyed(survey, None))
}

/// What is at `path`: its hashes, or a note that there is no file.
fn hash(roots: &LibraryRoots, path: &str) -> Result<OperationOutcome, Stopped> {
    let resolved = allowed(roots, path)?;
    match fs::metadata(&resolved) {
        Ok(metadata) if metadata.is_file() => {}
        Ok(_) => return Ok(OperationOutcome::noted("not a file")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(OperationOutcome::noted("nothing there"));
        }
        Err(error) => return Err(failed(format!("couldn't look at {path}"), error)),
    }
    let hashes =
        files::hash(&resolved).map_err(|error| failed(format!("couldn't read {path}"), error))?;
    Ok(OperationOutcome::done(Some(hashes)))
}

/// Check one disc's files for an Imported Rip (`check`), each checked to
/// be what the plan expects first, `threads` decoded at once.
fn check_rip(
    roots: &LibraryRoots,
    files: &[FileToRead],
    toc: Option<&discurator_protocol::DiscToc>,
    databases: Option<&Databases>,
    threads: Threads,
    left: &[Option<FileHashes>],
) -> Result<OperationOutcome, Stopped> {
    let mut resolved = Vec::with_capacity(files.len());
    for file in files {
        let path = allowed(roots, &file.path)?;
        expected(&path, &file.path, &file.expect, left)?;
        resolved.push(path);
    }
    let pairs: Vec<(&Path, &FileToRead)> =
        resolved.iter().map(PathBuf::as_path).zip(files).collect();
    Ok(check::check(&pairs, toc, databases, threads))
}

/// The loudness of `files`, one album, each checked to be what the plan
/// expects first.
fn measure_loudness(
    roots: &LibraryRoots,
    files: &[FileToRead],
    left: &[Option<FileHashes>],
) -> Result<OperationOutcome, Stopped> {
    if files.is_empty() {
        return Err(refused("there are no files to measure"));
    }
    let mut resolved = Vec::with_capacity(files.len());
    for file in files {
        let path = allowed(roots, &file.path)?;
        let hashes = expected(&path, &file.path, &file.expect, left)?;
        if hashes.audio_sha256.is_none() {
            return Err(refused(format!("{} isn't a FLAC file", file.path)));
        }
        resolved.push(path);
    }
    let paths: Vec<&Path> = resolved.iter().map(PathBuf::as_path).collect();
    let loudness = loudness::measure(&paths).map_err(|(index, why)| OperationOutcome::Failed {
        message: format!("{} {why}", files[index].path),
    })?;
    Ok(OperationOutcome::measured(loudness))
}

/// Delete what is at `path`, with everything in it, if it is inside a
/// library's trash: below a folder named [`TRASH_FOLDER`], not the folder
/// itself. Every check is made before anything is touched, and any that
/// fails refuses the operation:
///
/// - `path` is absolute and plain: no `..` or `.` level, no empty one, and
///   the trash folder's name exactly (the first level so named counts);
/// - the trash's parent, the library's root, is in the allowed roots, with
///   symlinks resolved ([`LibraryRoots::check`]);
/// - the trash folder there is a real folder, not a symbolic link;
/// - so is every level between it and `path`: nothing is reached through a
///   link, so a link inside the trash can't lead out of it;
/// - what is at `path`, walked without following links, is all on the
///   trash's filesystem: a filesystem mounted inside the trash is never
///   emptied.
///
/// Then a link at `path` is removed itself, never what it points to; a file
/// is unlinked; a folder is removed with everything in it, links inside
/// removed as links (the standard library's `remove_dir_all` doesn't follow
/// them, and walks by descriptor). Nothing at `path` is done, with a note.
/// The note says how much went.
///
/// As for the other operations, this is a check against a server that
/// names the wrong path, not a local user racing the job: a link swapped in
/// after the checks isn't caught.
fn remove(roots: &LibraryRoots, path: &str) -> Result<OperationOutcome, Stopped> {
    let (library, inside) = in_trash(path)?;
    let root = allowed(roots, &library)?;
    let trash = root.join(TRASH_FOLDER);
    match fs::symlink_metadata(&trash) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(metadata) if metadata.is_symlink() => {
            return Err(refused(format!(
                "the trash, {}, is a symbolic link: nothing is removed through one",
                trash.display()
            )));
        }
        Ok(_) => {
            return Err(refused(format!(
                "the trash, {}, isn't a directory",
                trash.display()
            )));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(OperationOutcome::noted("not there"));
        }
        Err(error) => return Err(failed(format!("couldn't look at {path}"), error)),
    }
    let device = fs::symlink_metadata(&trash)
        .map_err(|error| failed(format!("couldn't look at {path}"), error))?
        .dev();
    // Down from the trash, a level at a time, following no link.
    let mut target = trash;
    let levels = inside.len();
    for (index, level) in inside.iter().enumerate() {
        target.push(level);
        let metadata = match fs::symlink_metadata(&target) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(OperationOutcome::noted("not there"));
            }
            Err(error) => return Err(failed(format!("couldn't look at {path}"), error)),
        };
        if index + 1 < levels && !metadata.is_dir() {
            let what = if metadata.is_symlink() {
                "a symbolic link: nothing is removed through one"
            } else {
                "not a directory"
            };
            return Err(refused(format!(
                "{} in the trash is {what}",
                target.display()
            )));
        }
    }
    let metadata = fs::symlink_metadata(&target)
        .map_err(|error| failed(format!("couldn't look at {path}"), error))?;
    let (files, bytes) = if metadata.is_dir() {
        let mut counted = (0, 0);
        measure(&target, device, &mut counted)
            .map_err(|error| failed(format!("couldn't look through {path}"), error))?
            .map_err(|mounted| {
                refused(format!(
                    "{} is on another filesystem, mounted inside the trash: nothing was removed",
                    mounted.display()
                ))
            })?;
        fs::remove_dir_all(&target)
            .map_err(|error| failed(format!("couldn't remove {path}"), error))?;
        counted
    } else {
        fs::remove_file(&target)
            .map_err(|error| failed(format!("couldn't remove {path}"), error))?;
        (
            1,
            if metadata.is_file() {
                metadata.len()
            } else {
                0
            },
        )
    };
    files::sync_folder(&target);
    Ok(OperationOutcome::noted(format!(
        "removed {files} file{} ({bytes} bytes)",
        if files == 1 { "" } else { "s" }
    )))
}

/// `path` split where it enters a library's trash: the library's root (the
/// trash's parent) and the levels below the trash, at least one. Refused
/// unless `path` is absolute, plain (no `..`, `.` or empty level) and below
/// a level named exactly [`TRASH_FOLDER`].
fn in_trash(path: &str) -> Result<(String, Vec<String>), Stopped> {
    let not_in_trash = || {
        refused(format!(
            "{path} isn't inside a library's trash ({TRASH_FOLDER}), the only place anything \
             is removed"
        ))
    };
    if !path.starts_with('/') {
        return Err(refused(format!("{path} isn't an absolute path")));
    }
    let levels: Vec<&str> = path[1..].split('/').collect();
    if levels
        .iter()
        .any(|level| level.is_empty() || *level == "." || *level == "..")
    {
        return Err(refused(format!(
            "{path} has an empty, `.` or `..` level in it"
        )));
    }
    // What the standard library makes of it must be the same levels.
    let parsed: Vec<&std::ffi::OsStr> = Path::new(path)
        .components()
        .filter_map(|component| match component {
            Component::Normal(level) => Some(level),
            _ => None,
        })
        .collect();
    if parsed.len() != levels.len() {
        return Err(not_in_trash());
    }
    let Some(at) = levels.iter().position(|level| *level == TRASH_FOLDER) else {
        return Err(not_in_trash());
    };
    if at + 1 == levels.len() {
        return Err(refused(format!(
            "{path} is the trash itself: only what is inside it is removed"
        )));
    }
    let library = format!("/{}", levels[..at].join("/"));
    let inside = levels[at + 1..]
        .iter()
        .map(|level| (*level).to_owned())
        .collect();
    Ok((library, inside))
}

/// Count the files under the folder `dir` (and their bytes) into
/// `counted`, without following links: `Ok(Err(path))` names the first
/// thing found on another device than `device`.
fn measure(dir: &Path, device: u64, counted: &mut (u64, u64)) -> io::Result<Result<(), PathBuf>> {
    if fs::symlink_metadata(dir)?.dev() != device {
        return Ok(Err(dir.to_owned()));
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let metadata = fs::symlink_metadata(entry.path())?;
        if metadata.dev() != device {
            return Ok(Err(entry.path()));
        }
        if metadata.is_dir() {
            if let Err(mounted) = measure(&entry.path(), device, counted)? {
                return Ok(Err(mounted));
            }
        } else {
            counted.0 += 1;
            if metadata.is_file() {
                counted.1 += metadata.len();
            }
        }
    }
    Ok(Ok(()))
}

/// `path`, resolved, if it is inside the allowed roots now.
fn allowed(roots: &LibraryRoots, path: &str) -> Result<PathBuf, Stopped> {
    roots
        .check(Path::new(path))
        .map_err(|error| refused(error.to_string()))
}

/// The hash `expect` says the file shown as `path` has.
fn wanted(path: &str, expect: &Expect, left: &[Option<FileHashes>]) -> Result<Sha256, Stopped> {
    match expect {
        Expect::Sha256(sha256) => Ok(*sha256),
        Expect::WrittenBy(index) => match left.get(*index as usize) {
            Some(Some(file)) => Ok(file.sha256),
            _ => Err(refused(format!(
                "the plan says operation {index} left {path}, and it didn't"
            ))),
        },
    }
}

/// The hashes of the file at `resolved` (shown as `path`), if it is what
/// `expect` says.
fn expected(
    resolved: &Path,
    path: &str,
    expect: &Expect,
    left: &[Option<FileHashes>],
) -> Result<FileHashes, Stopped> {
    let wanted = wanted(path, expect, left)?;
    match fs::metadata(resolved) {
        Ok(metadata) if metadata.is_file() => {}
        Ok(_) => return Err(refused(format!("{path} isn't a file"))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(refused(format!("{path} isn't there")));
        }
        Err(error) => return Err(failed(format!("couldn't look at {path}"), error)),
    }
    let hashes =
        files::hash(resolved).map_err(|error| failed(format!("couldn't read {path}"), error))?;
    if hashes.sha256 != wanted {
        return Err(refused(format!(
            "{path} isn't what the plan expects: it has changed since (SHA-256 {}, not {wanted})",
            hashes.sha256
        )));
    }
    Ok(hashes)
}

/// The folder `resolved` (shown as `path`) goes in, which must be there.
fn folder_of<'a>(resolved: &'a Path, path: &str) -> Result<&'a Path, Stopped> {
    let folder = resolved
        .parent()
        .ok_or_else(|| refused(format!("{path} has no folder")))?;
    if folder.is_dir() {
        Ok(folder)
    } else {
        Err(refused(format!("the folder {path} goes in isn't there")))
    }
}

/// Nothing must be at `resolved` (shown as `path`): no file, directory or
/// link.
fn free(resolved: &Path, path: &str) -> Result<(), Stopped> {
    match fs::symlink_metadata(resolved) {
        Ok(_) => Err(refused(format!("something is already at {path}"))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(failed(format!("couldn't look at {path}"), error)),
    }
}

fn refused(message: impl Into<String>) -> OperationOutcome {
    OperationOutcome::Refused {
        message: message.into(),
    }
}

fn failed(what: String, error: io::Error) -> OperationOutcome {
    OperationOutcome::Failed {
        message: format!("{what}: {error}"),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::{
        os::unix::fs::MetadataExt,
        sync::{Arc, atomic::AtomicBool},
    };

    use discurator_protocol::{FileContent, JobId, VorbisComment};

    use super::*;
    use crate::files::tests::{Scratch, flac, sha256};

    struct Library {
        scratch: Scratch,
        roots: LibraryRoots,
    }

    impl Library {
        fn new(name: &str) -> Self {
            let scratch = Scratch::new(name);
            std::fs::create_dir(scratch.0.join("music")).unwrap();
            let roots = LibraryRoots::new([scratch.0.join("music")]).unwrap();
            Self { scratch, roots }
        }

        /// The absolute path of `relative` in the library.
        fn path(&self, relative: &str) -> String {
            format!("{}/music/{relative}", self.scratch.0.display())
        }

        fn file(&self, relative: &str, content: &[u8]) -> PathBuf {
            self.scratch.file(&format!("music/{relative}"), content)
        }

        fn run(&self, operations: Vec<Operation>) -> (JobOutcome, Vec<JobProgress>) {
            let job = Job {
                job_id: JobId(1),
                operations,
            };
            let mut reports = Vec::new();
            let outcome = run(&self.roots, &job, &AtomicBool::new(false), |message| {
                if let AgentMessage::JobProgress(progress) = message {
                    reports.push(progress)
                }
            });
            (outcome, reports)
        }
    }

    fn content(bytes: &[u8]) -> FileContent {
        FileContent::base64(bytes.to_vec())
    }

    fn outcomes(reports: &[JobProgress]) -> Vec<&OperationOutcome> {
        reports.iter().map(|report| &report.outcome).collect()
    }

    fn file_of(outcome: &OperationOutcome) -> &FileHashes {
        match outcome {
            OperationOutcome::Done {
                file: Some(file), ..
            } => file,
            other => panic!("expected a file, got {other:?}"),
        }
    }

    #[test]
    fn a_plan_is_carried_out_in_order() {
        let library = Library::new("exec-order");
        let audio = b"\xff\xf8frames";
        let rip = flac(&[], audio);
        let staged = library.file("staged.flac", &rip);
        library.file("Old/notes.txt", b"mine");
        let old = library.file("Old/old.flac", b"old");
        let (outcome, reports) = library.run(vec![
            Operation::Mkdir {
                path: library.path("A/B"),
            },
            Operation::Move {
                from: library.path("staged.flac"),
                to: library.path("A/B/01.flac"),
                expect: Expect::Sha256(sha256(&rip)),
            },
            Operation::WriteTags {
                path: library.path("A/B/01.flac"),
                expect: Expect::Sha256(sha256(&rip)),
                set: vec![VorbisComment::new("TITLE", "Automatic")],
                remove: vec![],
            },
            Operation::EmbedCover {
                path: library.path("A/B/01.flac"),
                expect: Expect::WrittenBy(2),
                image: content(crate::flac::tests::PNG),
                mime_type: "image/png".to_owned(),
            },
            Operation::WriteSidecar {
                path: library.path("A/B/cover.png"),
                content: content(crate::flac::tests::PNG),
                replaces: None,
            },
            Operation::Mkdir {
                path: library.path(".discurator-trash/t/Old"),
            },
            Operation::Trash {
                path: library.path("Old/old.flac"),
                to: library.path(".discurator-trash/t/Old/old.flac"),
                expect: Expect::Sha256(sha256(b"old")),
            },
            Operation::Rmdir {
                path: library.path("Old"),
            },
            Operation::Mkdir {
                path: library.path("A"),
            },
        ]);
        assert_eq!(outcome, JobOutcome::Succeeded);
        let outcomes = outcomes(&reports);
        assert_eq!(outcomes.len(), 9);
        assert_eq!(outcomes[0], &OperationOutcome::done(None));
        assert_eq!(file_of(outcomes[1]).sha256, sha256(&rip));
        let tagged = file_of(outcomes[2]);
        assert_eq!(tagged.audio_sha256, Some(sha256(audio)));
        let covered = file_of(outcomes[3]);
        assert_ne!(covered.sha256, tagged.sha256);
        assert_eq!(covered.audio_sha256, Some(sha256(audio)));
        assert_eq!(file_of(outcomes[4]).sha256, sha256(crate::flac::tests::PNG));
        assert_eq!(file_of(outcomes[6]).sha256, sha256(b"old"));
        assert_eq!(
            outcomes[7],
            &OperationOutcome::kept("not empty, so kept", vec!["notes.txt".to_owned()])
        );
        assert_eq!(outcomes[8], &OperationOutcome::noted("already there"));

        // The files are where the plan put them, as reported.
        let placed = library.scratch.0.join("music/A/B/01.flac");
        assert_eq!(files::hash(&placed).unwrap(), *covered);
        assert!(!staged.exists() && !old.exists());
        assert_eq!(library.scratch.names("music/A/B"), ["01.flac", "cover.png"]);
        assert_eq!(library.scratch.names("music/Old"), ["notes.txt"]);
        assert_eq!(
            library.scratch.names("music/.discurator-trash/t/Old"),
            ["old.flac"]
        );
    }

    /// The case of a folder that others' files are in, where a job moves one
    /// album's out and back under another case (#1362).
    #[test]
    fn a_folder_that_isnt_empty_changes_case_when_a_job_was_to_remove_it() {
        let library = Library::new("respelled");
        library.file("artist/one/01.flac", b"one");
        library.file("artist/two/01.flac", b"two");
        let ignores_case = library.scratch.0.join("music/ARTIST").exists();
        let moved = |from: &str, to: &str| Operation::Move {
            from: library.path(from),
            to: library.path(to),
            expect: Expect::Sha256(sha256(b"one")),
        };
        let mkdir = |path: &str| Operation::Mkdir {
            path: library.path(path),
        };
        let rmdir = |path: &str| Operation::Rmdir {
            path: library.path(path),
        };

        // One that is only made keeps the name it has.
        let (outcome, _) = library.run(vec![mkdir("Artist/three")]);
        assert_eq!(outcome, JobOutcome::Succeeded);
        let apart: &[&str] = if ignores_case {
            &["artist"]
        } else {
            &["Artist", "artist"]
        };
        assert_eq!(library.scratch.names("music"), apart);

        let (outcome, reports) = library.run(vec![
            mkdir("aside"),
            moved("artist/one/01.flac", "aside/01.flac"),
            rmdir("artist/one"),
            rmdir("artist"),
            mkdir("Artist/One"),
            moved("aside/01.flac", "Artist/One/01.flac"),
            rmdir("aside"),
        ]);
        assert_eq!(outcome, JobOutcome::Succeeded, "{reports:?}");
        if ignores_case {
            assert_eq!(library.scratch.names("music"), ["Artist"]);
            assert_eq!(
                library.scratch.names("music/Artist"),
                ["One", "three", "two"]
            );
        } else {
            assert_eq!(library.scratch.names("music"), ["Artist", "artist"]);
            assert_eq!(library.scratch.names("music/Artist"), ["One", "three"]);
            assert_eq!(library.scratch.names("music/artist"), ["two"]);
        }
    }

    #[test]
    fn preconditions_refuse_a_changed_tree() {
        let library = Library::new("exec-changed");
        let file = library.file("a.flac", &flac(&[], b"\xff\xf8"));
        library.file("taken.flac", b"someone else's");
        let planned = sha256(b"what the server last saw");
        let cases = [
            Operation::Move {
                from: library.path("a.flac"),
                to: library.path("b.flac"),
                expect: Expect::Sha256(planned),
            },
            Operation::Move {
                from: library.path("gone.flac"),
                to: library.path("b.flac"),
                expect: Expect::Sha256(planned),
            },
            Operation::Move {
                from: library.path("a.flac"),
                to: library.path("taken.flac"),
                expect: Expect::Sha256(sha256(&std::fs::read(&file).unwrap())),
            },
            Operation::Move {
                from: library.path("a.flac"),
                to: library.path("no/such/folder.flac"),
                expect: Expect::Sha256(sha256(&std::fs::read(&file).unwrap())),
            },
            Operation::WriteTags {
                path: library.path("a.flac"),
                expect: Expect::Sha256(planned),
                set: vec![],
                remove: vec![],
            },
            Operation::WriteSidecar {
                path: library.path("taken.flac"),
                content: content(b"x"),
                replaces: None,
            },
            Operation::WriteSidecar {
                path: library.path("taken.flac"),
                content: content(b"x"),
                replaces: Some(Expect::Sha256(planned)),
            },
            Operation::Trash {
                path: library.path("a.flac"),
                to: library.path("taken.flac"),
                expect: Expect::Sha256(sha256(&std::fs::read(&file).unwrap())),
            },
            Operation::Mkdir {
                path: library.path("taken.flac"),
            },
            Operation::EmbedCover {
                path: library.path("a.flac"),
                expect: Expect::WrittenBy(0),
                image: content(b""),
                mime_type: "image/png".to_owned(),
            },
        ];
        let before = (
            library.scratch.names("music"),
            std::fs::read(&file).unwrap(),
            std::fs::read(library.scratch.0.join("music/taken.flac")).unwrap(),
        );
        for operation in cases {
            let (outcome, reports) = library.run(vec![operation.clone()]);
            assert!(
                matches!(
                    reports[..],
                    [JobProgress {
                        outcome: OperationOutcome::Refused { .. },
                        ..
                    }]
                ),
                "{operation:?}: {reports:?}"
            );
            assert!(matches!(outcome, JobOutcome::Failed { .. }), "{outcome:?}");
            let after = (
                library.scratch.names("music"),
                std::fs::read(&file).unwrap(),
                std::fs::read(library.scratch.0.join("music/taken.flac")).unwrap(),
            );
            assert_eq!(after, before, "{operation:?}");
        }
    }

    #[test]
    fn a_job_stops_at_the_first_operation_not_done() {
        let library = Library::new("exec-stops");
        let (outcome, reports) = library.run(vec![
            Operation::WriteSidecar {
                path: library.path("one.txt"),
                content: content(b"1"),
                replaces: None,
            },
            Operation::Move {
                from: library.path("missing"),
                to: library.path("two.txt"),
                expect: Expect::Sha256(sha256(b"2")),
            },
            Operation::WriteSidecar {
                path: library.path("three.txt"),
                content: content(b"3"),
                replaces: None,
            },
        ]);
        assert_eq!(reports.len(), 2);
        let JobOutcome::Failed { message } = outcome else {
            panic!("{outcome:?}")
        };
        assert!(message.starts_with("operation 1 (move): "), "{message}");
        assert!(message.contains("missing isn't there"), "{message}");
        assert_eq!(library.scratch.names("music"), ["one.txt"]);
    }

    #[test]
    fn roots_are_checked_when_carried_out() {
        let library = Library::new("exec-roots");
        let outside = library.scratch.0.join("outside");
        std::fs::create_dir(&outside).unwrap();
        library.file("Album/a.txt", b"a");
        // Planned while Album was a folder in the library...
        let operations = vec![
            Operation::WriteSidecar {
                path: library.path("Album/cover.jpg"),
                content: content(b"jpeg"),
                replaces: None,
            },
            Operation::Mkdir {
                path: library.path("Album/CD1"),
            },
        ];
        // ...then swapped for a link out of it.
        std::fs::rename(
            library.scratch.0.join("music/Album"),
            library.scratch.0.join("music/Album.old"),
        )
        .unwrap();
        std::os::unix::fs::symlink(&outside, library.scratch.0.join("music/Album")).unwrap();
        for operation in operations {
            let (_, reports) = library.run(vec![operation]);
            let OperationOutcome::Refused { message } = &reports[0].outcome else {
                panic!("{reports:?}")
            };
            assert!(
                message.contains("isn't under any of the allowed"),
                "{message}"
            );
        }
        assert!(library.scratch.names("outside").is_empty());

        // Anywhere outside the roots, as named.
        let (_, reports) = library.run(vec![Operation::WriteSidecar {
            path: format!("{}/outside/x", library.scratch.0.display()),
            content: content(b"x"),
            replaces: None,
        }]);
        assert!(matches!(
            reports[0].outcome,
            OperationOutcome::Refused { .. }
        ));
        let (_, reports) = library.run(vec![Operation::Mkdir {
            path: library.path("../outside/y"),
        }]);
        assert!(matches!(
            reports[0].outcome,
            OperationOutcome::Refused { .. }
        ));
        assert!(library.scratch.names("outside").is_empty());
    }

    #[test]
    fn files_are_written_beside_and_renamed_into_place() {
        let library = Library::new("exec-rename");
        let path = library.file("a.flac", &flac(&[], b"\xff\xf8audio"));
        let inode = std::fs::metadata(&path).unwrap().ino();
        let (outcome, _) = library.run(vec![Operation::WriteTags {
            path: library.path("a.flac"),
            expect: Expect::Sha256(sha256(&std::fs::read(&path).unwrap())),
            set: vec![VorbisComment::new("TITLE", "x")],
            remove: vec![],
        }]);
        assert_eq!(outcome, JobOutcome::Succeeded);
        // A new file took its name; the old one was never written to.
        assert_ne!(std::fs::metadata(&path).unwrap().ino(), inode);
        assert_eq!(library.scratch.names("music"), ["a.flac"]);

        // A write that fails part way leaves the original and no temporary
        // file.
        let before = std::fs::read(&path).unwrap();
        let outcome = replace_checked(&path, "a.flac", sha256(b"\xff\xf8audio"), |file| {
            file.write_all(b"half").unwrap();
            Err("the disk is full".to_owned())
        })
        .unwrap_err();
        assert!(
            matches!(outcome, OperationOutcome::Failed { .. }),
            "{outcome:?}"
        );
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert_eq!(library.scratch.names("music"), ["a.flac"]);
    }

    #[test]
    fn a_tag_write_that_changes_the_audio_is_corruption() {
        let library = Library::new("exec-corrupt");
        let audio = b"\xff\xf8the music";
        let path = library.file("a.flac", &flac(&[], audio));
        let before = std::fs::read(&path).unwrap();
        // A writer that gets the metadata right and a byte of audio wrong.
        let outcome = replace_checked(&path, "a.flac", sha256(audio), |file| {
            crate::flac::write_tags(file, &[VorbisComment::new("TITLE", "x")], &[])?;
            use std::io::{Seek, SeekFrom};
            file.seek(SeekFrom::End(-1)).unwrap();
            file.write_all(b"!").unwrap();
            Ok(())
        })
        .unwrap_err();
        let OperationOutcome::Corrupted {
            expected, found, ..
        } = outcome
        else {
            panic!("{outcome:?}")
        };
        assert_eq!(expected, sha256(audio));
        assert_eq!(found, sha256(b"\xff\xf8the musi!"));
        // The original is untouched and the bad copy gone.
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert_eq!(library.scratch.names("music"), ["a.flac"]);
    }

    #[test]
    fn a_cancelled_job_stops_between_operations() {
        let library = Library::new("exec-cancel");
        let job = Job {
            job_id: JobId(1),
            operations: ["a", "b", "c"]
                .map(|name| Operation::WriteSidecar {
                    path: library.path(name),
                    content: content(name.as_bytes()),
                    replaces: None,
                })
                .to_vec(),
        };
        let cancel = AtomicBool::new(false);
        let mut done = 0;
        let outcome = run(&library.roots, &job, &cancel, |_| {
            done += 1;
            // Asked while the first was being carried out.
            cancel.store(true, Ordering::Release);
        });
        assert_eq!(outcome, JobOutcome::Cancelled);
        assert_eq!(done, 1);
        assert_eq!(library.scratch.names("music"), ["a"]);
    }

    /// Asked to stop while it moves the last file out of a folder, it removes
    /// the folder first (#1243).
    #[test]
    fn a_cancelled_job_removes_the_folder_it_has_just_emptied() {
        let library = Library::new("exec-cancel-emptied");
        library.file("A/CD1/01.flac", b"one");
        library.file("A/CD2/01.flac", b"two");
        let moved = |disc: &str, content: &[u8]| Operation::Move {
            from: library.path(&format!("A/{disc}/01.flac")),
            to: library.path(&format!("{disc}.flac")),
            expect: Expect::Sha256(sha256(content)),
        };
        let rmdir = |path: &str| Operation::Rmdir {
            path: library.path(path),
        };
        let job = Job {
            job_id: JobId(1),
            operations: vec![
                moved("CD1", b"one"),
                rmdir("A/CD1"),
                moved("CD2", b"two"),
                rmdir("A/CD2"),
                rmdir("A"),
            ],
        };
        let cancel = AtomicBool::new(false);
        let mut done = 0;
        let outcome = run(&library.roots, &job, &cancel, |_| {
            done += 1;
            cancel.store(true, Ordering::Release);
        });
        assert_eq!(outcome, JobOutcome::Cancelled);
        assert_eq!(done, 2);
        assert_eq!(library.scratch.names("music/A"), ["CD2"]);

        // One stopped before it did anything does nothing.
        let job = Job {
            job_id: JobId(2),
            operations: vec![rmdir("A/CD1"), rmdir("A")],
        };
        let outcome = run(&library.roots, &job, &cancel, |_| {
            panic!("it did something")
        });
        assert_eq!(outcome, JobOutcome::Cancelled);

        // Nothing is left to stop once the last file is where it goes.
        let job = Job {
            job_id: JobId(3),
            operations: vec![moved("CD2", b"two"), rmdir("A/CD2"), rmdir("A")],
        };
        cancel.store(false, Ordering::Release);
        let outcome = run(&library.roots, &job, &cancel, |_| {
            cancel.store(true, Ordering::Release);
        });
        assert_eq!(outcome, JobOutcome::Succeeded);
        assert_eq!(library.scratch.names("music"), ["CD1.flac", "CD2.flac"]);
    }

    #[test]
    fn hashing_reports_what_is_there_and_goes_on_past_what_isnt() {
        let library = Library::new("exec-hash");
        let rip = flac(&[], b"\xff\xf8frames");
        library.file("A/01.flac", &rip);
        std::fs::create_dir(library.scratch.0.join("music/A/folder")).unwrap();
        let (outcome, reports) = library.run(vec![
            Operation::Hash {
                path: library.path("A/gone.flac"),
            },
            Operation::Hash {
                path: library.path("A/folder"),
            },
            Operation::Hash {
                path: library.path("A/01.flac"),
            },
        ]);
        assert_eq!(outcome, JobOutcome::Succeeded);
        let outcomes = outcomes(&reports);
        assert_eq!(*outcomes[0], OperationOutcome::noted("nothing there"));
        assert_eq!(*outcomes[1], OperationOutcome::noted("not a file"));
        let file = file_of(outcomes[2]);
        assert_eq!(file.sha256, sha256(&rip));
        assert!(file.audio_sha256.is_some());
        // Outside the roots is still refused.
        let (_, reports) = library.run(vec![Operation::Hash {
            path: "/etc/hostname".to_owned(),
        }]);
        assert!(matches!(
            reports[0].outcome,
            OperationOutcome::Refused { .. }
        ));
    }

    /// A job that only hashes goes on past what it can't read, and fails at
    /// its end naming each (#1475).
    #[test]
    fn hashing_goes_on_past_files_that_cant_be_read_and_fails_naming_them() {
        let library = Library::new("exec-unreadable");
        let hash = |path: &str| Operation::Hash {
            path: library.path(path),
        };
        let first = library.file("A/01.flac", b"one");
        library.file("A/02.flac", b"two");
        let third = library.file("A/03.flac", b"three");
        library.file("A/04.flac", b"four");
        let operations = vec![
            hash("A/01.flac"),
            hash("A/02.flac"),
            hash("A/03.flac"),
            hash("A/gone.flac"),
            hash("A/04.flac"),
        ];
        let bad = crate::faults::unreadable(&first);
        let (outcome, reports) = library.run(operations.clone());
        let why = |path: &str| {
            format!(
                "couldn't read {}: Input/output error (os error 5)",
                library.path(path)
            )
        };
        assert_eq!(
            outcome,
            JobOutcome::Failed {
                message: format!("1 of 5 files couldn't be checked: {}", why("A/01.flac"))
            }
        );
        let reported: Vec<u32> = reports.iter().map(|report| report.operation).collect();
        assert_eq!(reported, [0, 1, 2, 3, 4]);
        let found = outcomes(&reports);
        assert_eq!(
            *found[0],
            OperationOutcome::Failed {
                message: why("A/01.flac")
            }
        );
        assert_eq!(file_of(found[1]).sha256, sha256(b"two"));
        assert_eq!(*found[3], OperationOutcome::noted("nothing there"));
        assert_eq!(file_of(found[4]).sha256, sha256(b"four"));

        // Several are all named.
        let another = crate::faults::unreadable(&third);
        let (outcome, _) = library.run(operations.clone());
        assert_eq!(
            outcome,
            JobOutcome::Failed {
                message: format!(
                    "2 of 5 files couldn't be checked: {}; {}",
                    why("A/01.flac"),
                    why("A/03.flac")
                )
            }
        );

        // Asked to stop, it stops there, whatever it couldn't read.
        let job = Job {
            job_id: JobId(1),
            operations: operations.clone(),
        };
        let cancel = AtomicBool::new(false);
        let mut reported = 0;
        let outcome = run(&library.roots, &job, &cancel, |_| {
            reported += 1;
            cancel.store(true, Ordering::Release);
        });
        assert_eq!(outcome, JobOutcome::Cancelled);
        assert_eq!(reported, 1);

        // Moved away, one is missing; the other reads again.
        std::fs::rename(&first, library.scratch.0.join("lost.flac")).unwrap();
        drop(another);
        let (outcome, reports) = library.run(operations);
        assert_eq!(outcome, JobOutcome::Succeeded);
        assert_eq!(
            *outcomes(&reports)[0],
            OperationOutcome::noted("nothing there")
        );
        drop(bad);
    }

    #[test]
    fn a_job_that_changes_files_ends_at_the_first_it_cant_read() {
        let library = Library::new("exec-unreadable-change");
        let bad = library.file("A/01.flac", b"one");
        library.file("A/02.flac", b"two");
        let bad = crate::faults::unreadable(&bad);
        let (outcome, reports) = library.run(vec![
            Operation::Hash {
                path: library.path("A/01.flac"),
            },
            Operation::Move {
                from: library.path("A/02.flac"),
                to: library.path("A/03.flac"),
                expect: Expect::Sha256(sha256(b"two")),
            },
        ]);
        let JobOutcome::Failed { message } = outcome else {
            panic!("expected a failure, got {outcome:?}")
        };
        assert!(
            message.starts_with("operation 0 (hash): couldn't read "),
            "{message}"
        );
        assert_eq!(reports.len(), 1);
        assert_eq!(library.scratch.names("music/A"), ["01.flac", "02.flac"]);
        drop(bad);
    }

    #[test]
    fn many_files_that_cant_be_read_are_counted_and_some_named() {
        let failures: Vec<String> = (0..12).map(|n| format!("couldn't read {n}")).collect();
        assert_eq!(
            not_checked(&failures, 40),
            "12 of 40 files couldn't be checked: couldn't read 0; couldn't read 1; \
             couldn't read 2; couldn't read 3; couldn't read 4; couldn't read 5; \
             couldn't read 6; couldn't read 7; couldn't read 8; couldn't read 9; and 2 more"
        );
    }

    #[test]
    fn loudness_is_measured_from_files_as_the_plan_expects_them() {
        use crate::testing::{sine, verbatim_flac};
        let library = Library::new("exec-loudness");
        let tone = sine(44_100, 1_000.0, -23.0, 2.0);
        let one = verbatim_flac(44_100, &[tone.clone(), tone.clone()]);
        let two = verbatim_flac(44_100, &[tone.clone(), vec![0; tone.len()]]);
        library.file("A/01.flac", &one);
        library.file("A/02.flac", &two);
        let read = |path: &str, bytes: &[u8]| FileToRead {
            path: library.path(path),
            expect: Expect::Sha256(sha256(bytes)),
        };
        let (outcome, reports) = library.run(vec![Operation::MeasureLoudness {
            files: vec![read("A/01.flac", &one), read("A/02.flac", &two)],
        }]);
        assert_eq!(outcome, JobOutcome::Succeeded);
        let OperationOutcome::Done {
            loudness: Some(loudness),
            file: None,
            ..
        } = &reports[0].outcome
        else {
            panic!("{:?}", reports[0].outcome)
        };
        let [one, two] = [0, 1].map(|i| loudness.tracks[i].integrated.unwrap());
        assert!((one + 23.0).abs() < 0.1, "{one}");
        // One channel of the two: 3 dB quieter.
        assert!((two + 26.0).abs() < 0.1, "{two}");
        assert!(loudness.album.integrated.unwrap() < one);

        // A file that has changed since is refused, before anything is read.
        let (_, reports) = library.run(vec![Operation::MeasureLoudness {
            files: vec![read("A/01.flac", &one_changed())],
        }]);
        assert!(
            matches!(&reports[0].outcome, OperationOutcome::Refused { message } if message.contains("changed")),
            "{:?}",
            reports[0].outcome
        );
        fn one_changed() -> Vec<u8> {
            b"something else".to_vec()
        }
    }

    #[test]
    fn a_job_with_an_operation_this_agent_doesnt_know_isnt_started() {
        let library = Library::new("exec-unknown");
        let (outcome, reports) = library.run(vec![
            Operation::WriteSidecar {
                path: library.path("a"),
                content: content(b"a"),
                replaces: None,
            },
            Operation::Unknown,
        ]);
        assert!(reports.is_empty());
        assert!(matches!(outcome, JobOutcome::Failed { message } if message.contains("upgrade")));
        assert!(library.scratch.names("music").is_empty());
    }

    // --- remove: only inside the trash ---

    /// Every path under `dir`, relative, sorted, found without following
    /// links (a link is listed as `name -> target`), with each file's
    /// content: to show nothing changed.
    fn tree(dir: &Path) -> Vec<String> {
        fn walk(dir: &Path, base: &Path, into: &mut Vec<String>) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                let name = path.strip_prefix(base).unwrap().display().to_string();
                let metadata = fs::symlink_metadata(&path).unwrap();
                if metadata.is_symlink() {
                    into.push(format!(
                        "{name} -> {}",
                        fs::read_link(&path).unwrap().display()
                    ));
                } else if metadata.is_dir() {
                    into.push(format!("{name}/"));
                    walk(&path, base, into);
                } else {
                    into.push(format!("{name} = {:?}", fs::read(&path).unwrap()));
                }
            }
        }
        let mut found = Vec::new();
        walk(dir, dir, &mut found);
        found.sort();
        found
    }

    fn remove_op(path: String) -> Operation {
        Operation::Remove { path }
    }

    fn assert_refused(outcome: &OperationOutcome, needle: &str) {
        match outcome {
            OperationOutcome::Refused { message } => {
                assert!(
                    message.contains(needle),
                    "{message:?} doesn't say {needle:?}"
                )
            }
            other => panic!("expected a refusal saying {needle:?}, got {other:?}"),
        }
    }

    /// A library with a trash of two folders, files outside the trash, and
    /// a secret outside the roots.
    fn place(library: &Library, wanted: &[u8], replaces: Option<Replaced>) -> Operation {
        Operation::PlaceCopy {
            from: library.path("source/1.flac"),
            to: library.path("mirror/1.flac"),
            expect: Expect::Sha256(sha256(wanted)),
            replaces,
        }
    }

    fn old(content: &[u8], keep: Option<String>) -> Option<Replaced> {
        Some(Replaced {
            expect: Expect::Sha256(sha256(content)),
            keep,
        })
    }

    /// A server whose spool has `bytes` as every Transfer file, and that
    /// does `meanwhile` when half of them are sent.
    async fn spool(bytes: Vec<u8>, meanwhile: impl Fn() + Clone + Send + Sync + 'static) -> Relay {
        use axum::{body::Bytes, routing::get};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let state = discurator_protocol::TransferFileState {
            size: bytes.len() as u64,
            received: bytes.len() as u64,
            complete: true,
        };
        let state = serde_json::to_string(&state).unwrap();
        let content = move || {
            let bytes = bytes.clone();
            let meanwhile = meanwhile.clone();
            async move {
                let half = Bytes::copy_from_slice(&bytes[..bytes.len() / 2]);
                let rest = Bytes::copy_from_slice(&bytes[bytes.len() / 2..]);
                let parts = [half, rest].into_iter().map(move |part| {
                    meanwhile();
                    Ok::<_, std::convert::Infallible>(part)
                });
                axum::body::Body::from_stream(futures_util::stream::iter(parts))
            }
        };
        let path = discurator_protocol::jobs::TRANSFER_FILE_PATH;
        let app = axum::Router::new()
            .route(path, get(move || async move { state }))
            .route(&format!("{path}/content"), get(content));
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let target =
            crate::session::Target::new(&format!("http://{address}"), "token".to_owned()).unwrap();
        Relay::new(&target).unwrap()
    }

    /// Fetch `new` to `A/01.flac`, in place of `old`.
    async fn fetched(
        library: &Arc<Library>,
        relay: Relay,
        new: &[u8],
        old: &[u8],
        keep: Option<&str>,
        metadata_only: bool,
    ) -> OperationOutcome {
        let operation = Operation::Download {
            metadata_only,
            transfer_file: 7,
            to: library.path("A/01.flac"),
            sha256: sha256(new),
            replaces: Some(Replaced {
                expect: Expect::Sha256(sha256(old)),
                keep: keep.map(|keep| library.path(keep)),
            }),
        };
        let library = library.clone();
        tokio::task::spawn_blocking(move || {
            let context = Context {
                roots: &library.roots,
                databases: None,
                relay: Some(&relay),
                spool: None,
                threads: Threads::default(),
            };
            let job = Job {
                job_id: JobId(1),
                operations: vec![operation],
            };
            let mut outcome = None;
            run_in(&context, &job, &AtomicBool::new(false), |message| {
                if let AgentMessage::JobProgress(progress) = message {
                    outcome = Some(progress.outcome);
                }
            });
            outcome.unwrap()
        })
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn a_fetch_replaces_only_what_the_plan_says_and_keeps_other_audio() {
        let library = Arc::new(Library::new("exec-fetch-over"));
        let (old, new) = (flac(&[], b"\xff\xf8old"), flac(&[], b"\xff\xf8new"));
        let at = library.file("A/01.flac", &old);
        library.file(".discurator-trash/now/A/other", b"other");
        let relay = spool(new.clone(), || ()).await;

        // Other audio, and the plan doesn't say where to keep it.
        let outcome = fetched(&library, relay.clone(), &new, &old, None, false).await;
        assert!(
            matches!(outcome, OperationOutcome::Refused { .. }),
            "{outcome:?}"
        );
        assert_eq!(std::fs::read(&at).unwrap(), old);

        let keep = ".discurator-trash/now/A/01.flac";
        let outcome = fetched(&library, relay.clone(), &new, &old, Some(keep), false).await;
        assert_eq!(file_of(&outcome).sha256, sha256(&new));
        assert_eq!(std::fs::read(&at).unwrap(), new);
        assert_eq!(std::fs::read(library.path(keep)).unwrap(), old);
        // Carried out again, as after an outcome was lost, it is done.
        let outcome = fetched(&library, relay, &new, &old, Some(keep), false).await;
        assert_eq!(file_of(&outcome).sha256, sha256(&new));
        assert_eq!(std::fs::read(library.path(keep)).unwrap(), old);
    }

    #[tokio::test]
    async fn a_file_that_changes_while_its_new_version_is_fetched_stays() {
        let library = Arc::new(Library::new("exec-fetch-changed"));
        // Only tags differ, so the old one isn't kept.
        let audio = b"\xff\xf8frames";
        let old = flac(&[(4, b"old tags")], audio);
        let new = flac(&[(4, b"new tags")], audio);
        let at = library.file("A/01.flac", &old);
        let there = at.clone();
        let relay = spool(new.clone(), move || {
            std::fs::write(&there, b"someone's").unwrap();
        })
        .await;
        let outcome = fetched(&library, relay, &new, &old, None, false).await;
        assert!(
            matches!(outcome, OperationOutcome::Refused { .. }),
            "{outcome:?}"
        );
        assert_eq!(std::fs::read(&at).unwrap(), b"someone's");
    }

    #[tokio::test]
    async fn new_tags_go_around_the_audio_that_is_there_or_the_whole_file_is_asked_for() {
        let library = Arc::new(Library::new("exec-fetch-metadata"));
        let audio = b"\xff\xf8frames";
        let old = flac(&[(4, b"old tags")], audio);
        let new = flac(&[(4, b"tags that are new")], audio);
        let at = library.file("A/01.flac", &old);
        let before = (new.len() - audio.len()) as u64;
        let good = [&before.to_be_bytes()[..], &new[..before as usize]].concat();
        let mut bad = good.clone();
        *bad.last_mut().unwrap() ^= 1;
        let instead = |outcome: &OperationOutcome| {
            let OperationOutcome::Done { file, note, .. } = outcome else {
                panic!("{outcome:?}");
            };
            (file.clone(), note.clone().unwrap())
        };

        // Damaged on its way: nothing is touched, and nothing is left.
        for bad in [
            bad,
            good[..5].to_vec(),
            b"\xff\xff\xff\xff\xff\xff\xff\xffx".to_vec(),
        ] {
            let relay = spool(bad, || ()).await;
            let outcome = fetched(&library, relay, &new, &old, None, true).await;
            assert_eq!(instead(&outcome).0, None);
            assert_eq!(std::fs::read(&at).unwrap(), old);
            assert_eq!(library.scratch.names("music/A"), ["01.flac"]);
        }

        // Another file is there by the time it has come, and it stays.
        let there = at.clone();
        let relay = spool(good.clone(), move || {
            std::fs::write(&there, b"someone's").unwrap();
        })
        .await;
        let outcome = fetched(&library, relay, &new, &old, None, true).await;
        assert_eq!(instead(&outcome).0.unwrap().sha256, sha256(b"someone's"));
        assert_eq!(std::fs::read(&at).unwrap(), b"someone's");
        assert_eq!(library.scratch.names("music/A"), ["01.flac"]);

        std::fs::write(&at, &old).unwrap();
        let keep = ".discurator-trash/now/A/01.flac";
        library.file(".discurator-trash/now/A/other", b"other");
        let relay = spool(good, || ()).await;
        for _ in 0..2 {
            // The second time it is done already.
            let outcome = fetched(&library, relay.clone(), &new, &old, Some(keep), true).await;
            assert_eq!(file_of(&outcome).sha256, sha256(&new));
            assert_eq!(std::fs::read(&at).unwrap(), new);
            assert_eq!(std::fs::read(library.path(keep)).unwrap(), old);
            assert_eq!(library.scratch.names("music/A"), ["01.flac"]);
        }
    }

    #[test]
    fn a_mirrors_copy_has_data_of_its_own() {
        let library = Library::new("exec-place");
        let new = flac(&[], b"\xff\xf8one");
        let source = library.file("source/1.flac", &new);
        std::fs::create_dir(library.scratch.0.join("music/mirror")).unwrap();
        let target = library.scratch.0.join("music/mirror/1.flac");
        // One a stopped try left half written is started again.
        let mut left = TempFile::copied_for(&source, &target).unwrap();
        left.file.write_all(b"half").unwrap();
        std::mem::forget(left);
        assert_eq!(library.scratch.names("music/mirror").len(), 1);

        let inode = |path: &Path| std::fs::metadata(path).unwrap().ino();
        let (outcome, reports) = library.run(vec![place(&library, &new, None)]);
        assert_eq!(outcome, JobOutcome::Succeeded);
        assert_eq!(file_of(&reports[0].outcome), &files::hash(&source).unwrap());
        assert_eq!(library.scratch.names("music/mirror"), ["1.flac"]);
        assert_ne!(inode(&source), inode(&target));
        assert_eq!(std::fs::metadata(&source).unwrap().nlink(), 1);

        // There already: done, and the file isn't written again.
        let before = inode(&target);
        let (outcome, _) = library.run(vec![place(&library, &new, None)]);
        assert_eq!(outcome, JobOutcome::Succeeded);
        assert_eq!(inode(&target), before);

        // A hard link of the source isn't a copy of it.
        std::fs::remove_file(&target).unwrap();
        std::fs::hard_link(&source, &target).unwrap();
        let (outcome, _) = library.run(vec![place(&library, &new, None)]);
        assert_eq!(outcome, JobOutcome::Succeeded);
        assert_ne!(inode(&source), inode(&target));
        assert_eq!(std::fs::read(&target).unwrap(), new);
    }

    #[test]
    fn a_mirrors_copy_replaces_only_what_the_plan_says_and_keeps_other_audio() {
        let library = Library::new("exec-place-over");
        let (new, retagged, ripped) = (
            flac(&[], b"\xff\xf8one"),
            flac(&[(4, b"tags")], b"\xff\xf8one"),
            flac(&[], b"\xff\xf8two"),
        );
        library.file("source/1.flac", &new);
        std::fs::create_dir_all(library.scratch.0.join("music/.discurator-trash/t")).unwrap();
        let kept = library.path(".discurator-trash/t/1.flac");
        let target = library.scratch.0.join("music/mirror/1.flac");
        let refused = |operation: Operation, there: &[u8]| {
            let (_, reports) = library.run(vec![operation]);
            assert!(
                matches!(reports[0].outcome, OperationOutcome::Refused { .. }),
                "{:?}",
                reports[0].outcome
            );
            assert_eq!(std::fs::read(&target).unwrap(), there);
            assert_eq!(library.scratch.names("music/mirror"), ["1.flac"]);
        };
        // A file nobody told the plan of, with or without another expected.
        library.file("mirror/1.flac", b"someone's");
        refused(place(&library, &new, None), b"someone's");
        refused(
            place(&library, &new, old(&ripped, Some(kept.clone()))),
            b"someone's",
        );
        // Other audio must be kept.
        library.file("mirror/1.flac", &ripped);
        refused(place(&library, &new, old(&ripped, None)), &ripped);
        // A source that has changed on its disk isn't sent.
        refused(
            place(&library, b"as recorded", old(&ripped, Some(kept.clone()))),
            &ripped,
        );
        assert!(
            library
                .scratch
                .names("music/.discurator-trash/t")
                .is_empty()
        );

        // Kept in the trash, also when an earlier try stopped after that.
        for stopped in [false, true] {
            let _ = std::fs::remove_file(&kept);
            library.file("mirror/1.flac", &ripped);
            if stopped {
                std::fs::hard_link(&target, &kept).unwrap();
            }
            let (outcome, _) = library.run(vec![place(
                &library,
                &new,
                old(&ripped, Some(kept.clone())),
            )]);
            assert_eq!(outcome, JobOutcome::Succeeded);
            assert_eq!(std::fs::read(&target).unwrap(), new);
            assert_eq!(std::fs::read(&kept).unwrap(), ripped);
            assert_eq!(std::fs::metadata(&kept).unwrap().nlink(), 1);
        }

        // The same audio with other tags may go.
        library.file("mirror/1.flac", &retagged);
        let (outcome, _) = library.run(vec![place(&library, &new, old(&retagged, None))]);
        assert_eq!(outcome, JobOutcome::Succeeded);
        assert_eq!(std::fs::read(&target).unwrap(), new);
        // Nothing there, though the plan says something is.
        std::fs::remove_file(&target).unwrap();
        let (outcome, _) = library.run(vec![place(&library, &new, old(&retagged, None))]);
        assert_eq!(outcome, JobOutcome::Succeeded);
        assert_eq!(library.scratch.names("music/mirror"), ["1.flac"]);
    }

    fn trash_library(name: &str) -> Library {
        let library = Library::new(name);
        library.file(".discurator-trash/t1/A/01.flac", b"one");
        library.file(".discurator-trash/t1/notes.txt", b"notes");
        fs::create_dir_all(library.scratch.0.join("music/.discurator-trash/t1/Empty")).unwrap();
        library.file(".discurator-trash/t2/two.flac", b"two");
        library.file("Keep/keep.flac", b"keep");
        library.scratch.file("secret/keep.txt", b"secret");
        library
    }

    #[test]
    fn remove_deletes_a_trash_folder_with_everything_in_it_and_nothing_else() {
        let library = trash_library("exec-remove");
        let scratch = &library.scratch.0;
        // Links inside the folder, out of the roots and into the library:
        // removed as links, what they point to kept.
        std::os::unix::fs::symlink(
            scratch.join("secret"),
            scratch.join("music/.discurator-trash/t1/out"),
        )
        .unwrap();
        std::os::unix::fs::symlink(
            scratch.join("music/Keep/keep.flac"),
            scratch.join("music/.discurator-trash/t1/A/in.flac"),
        )
        .unwrap();
        let (outcome, reports) = library.run(vec![
            remove_op(library.path(".discurator-trash/t1")),
            remove_op(library.path(".discurator-trash/t2/two.flac")),
            remove_op(library.path(".discurator-trash/t3")),
        ]);
        assert_eq!(outcome, JobOutcome::Succeeded);
        let outcomes = outcomes(&reports);
        assert_eq!(
            outcomes[0],
            &OperationOutcome::noted("removed 4 files (8 bytes)")
        );
        assert_eq!(
            outcomes[1],
            &OperationOutcome::noted("removed 1 file (3 bytes)")
        );
        assert_eq!(outcomes[2], &OperationOutcome::noted("not there"));
        assert_eq!(
            tree(scratch),
            [
                "music/",
                "music/.discurator-trash/",
                "music/.discurator-trash/t2/",
                "music/Keep/",
                "music/Keep/keep.flac = [107, 101, 101, 112]",
                "secret/",
                "secret/keep.txt = [115, 101, 99, 114, 101, 116]",
            ]
        );
    }

    #[test]
    fn remove_refuses_anything_outside_the_trash() {
        let library = trash_library("exec-remove-outside");
        let scratch = library.scratch.0.clone();
        // A trash outside the allowed roots.
        library
            .scratch
            .file("elsewhere/.discurator-trash/x/old.flac", b"old");
        let before = tree(&scratch);
        let root = library.path("");
        let root = root.trim_end_matches('/');
        for (path, needle) in [
            (
                library.path("Keep/keep.flac"),
                "isn't inside a library's trash",
            ),
            (library.path("Keep"), "isn't inside a library's trash"),
            (root.to_owned(), "isn't inside a library's trash"),
            (library.path(".discurator-trash"), "the trash itself"),
            (library.path(".discurator-trash/../Keep"), "`..`"),
            (library.path(".discurator-trash/t1/../../Keep"), "`..`"),
            (library.path(".discurator-trash/./t1"), "`.`"),
            (library.path(".discurator-trash//t1"), "empty"),
            (library.path(".discurator-trash/t1/"), "empty"),
            // Not the trash's name, even where the filesystem ignores case.
            (
                library.path(".Discurator-Trash/t1"),
                "isn't inside a library's trash",
            ),
            (
                library.path(".discurator-trash-old/t1"),
                "isn't inside a library's trash",
            ),
            (
                "music/.discurator-trash/t1".to_owned(),
                "isn't an absolute path",
            ),
            (
                format!("{}/elsewhere/.discurator-trash/x", scratch.display()),
                "isn't under any of the allowed library roots",
            ),
            (
                "/.discurator-trash/x".to_owned(),
                "isn't under any of the allowed library roots",
            ),
        ] {
            let outcome = execute(&library.roots, &remove_op(path.clone()), &[]);
            assert_refused(&outcome, needle);
            assert_eq!(tree(&scratch), before, "{path} changed something");
        }
    }

    #[test]
    fn remove_never_reaches_through_a_symlink() {
        let library = trash_library("exec-remove-links");
        let scratch = library.scratch.0.clone();
        // In the trash, links out of the roots and into the library.
        std::os::unix::fs::symlink(
            scratch.join("secret"),
            scratch.join("music/.discurator-trash/out"),
        )
        .unwrap();
        std::os::unix::fs::symlink(
            scratch.join("music/Keep"),
            scratch.join("music/.discurator-trash/t1/in"),
        )
        .unwrap();
        let before = tree(&scratch);
        for path in [
            library.path(".discurator-trash/out/keep.txt"),
            library.path(".discurator-trash/out/new"),
            library.path(".discurator-trash/t1/in/keep.flac"),
        ] {
            let outcome = execute(&library.roots, &remove_op(path.clone()), &[]);
            assert_refused(&outcome, "symbolic link");
            assert_eq!(tree(&scratch), before, "{path} changed something");
        }
        // The links themselves go, and only they.
        for link in [".discurator-trash/out", ".discurator-trash/t1/in"] {
            let outcome = execute(&library.roots, &remove_op(library.path(link)), &[]);
            assert_eq!(outcome, OperationOutcome::noted("removed 1 file (0 bytes)"));
        }
        assert_eq!(
            fs::read(scratch.join("secret/keep.txt")).unwrap(),
            b"secret"
        );
        assert_eq!(
            fs::read(scratch.join("music/Keep/keep.flac")).unwrap(),
            b"keep"
        );
        assert!(
            scratch
                .join("music/.discurator-trash/t1/A/01.flac")
                .exists()
        );
    }

    #[test]
    fn a_trash_that_is_a_symlink_is_never_emptied() {
        for (name, target) in [
            ("exec-remove-trash-out", "secret"),
            ("exec-remove-trash-in", "music/Keep"),
        ] {
            let library = Library::new(name);
            let scratch = library.scratch.0.clone();
            library.file("Keep/keep.flac", b"keep");
            library.scratch.file("secret/keep.txt", b"secret");
            fs::create_dir_all(scratch.join(target).join("t1")).unwrap();
            library.scratch.file(&format!("{target}/t1/old"), b"old");
            std::os::unix::fs::symlink(
                scratch.join(target),
                scratch.join("music/.discurator-trash"),
            )
            .unwrap();
            let before = tree(&scratch);
            for path in [
                library.path(".discurator-trash/t1"),
                library.path(".discurator-trash/t1/old"),
                library.path(".discurator-trash/keep.txt"),
            ] {
                let outcome = execute(&library.roots, &remove_op(path.clone()), &[]);
                assert_refused(&outcome, "is a symbolic link");
                assert_eq!(tree(&scratch), before, "{name}: {path} changed something");
            }
        }
    }

    #[test]
    fn a_library_reached_through_a_symlink_out_of_the_roots_is_refused() {
        let library = Library::new("exec-remove-root-link");
        let scratch = library.scratch.0.clone();
        library
            .scratch
            .file("secret/.discurator-trash/t1/old", b"old");
        std::os::unix::fs::symlink(scratch.join("secret"), scratch.join("music/escape")).unwrap();
        let before = tree(&scratch);
        let outcome = execute(
            &library.roots,
            &remove_op(library.path("escape/.discurator-trash/t1")),
            &[],
        );
        assert_refused(&outcome, "isn't under any of the allowed library roots");
        assert_eq!(tree(&scratch), before);
    }

    #[test]
    fn nothing_on_another_filesystem_is_removed() {
        let library = trash_library("exec-remove-device");
        let trash = library.scratch.0.join("music/.discurator-trash");
        let device = fs::symlink_metadata(&trash).unwrap().dev();
        let mut counted = (0, 0);
        assert_eq!(
            measure(&trash.join("t1"), device, &mut counted).unwrap(),
            Ok(())
        );
        assert_eq!(counted, (2, 8));
        // As a filesystem mounted inside the trash would look.
        let mut counted = (0, 0);
        assert_eq!(
            measure(&trash.join("t1"), device + 1, &mut counted).unwrap(),
            Err(trash.join("t1"))
        );
    }

    #[test]
    fn a_survey_lists_everything_but_the_known_files_and_touches_nothing() {
        let library = Library::new("exec-survey");
        library.file("A/B/01.flac", b"one");
        library.file("A/B/.DS_Store", b"finder");
        library.file("A/B/scans/back.jpg", b"jpeg");
        library.file("A/B/rip.log", b"log");
        std::os::unix::fs::symlink("rip.log", library.scratch.0.join("music/A/B/link")).unwrap();
        let before = tree(&library.scratch.0);
        let outcome = execute(
            &library.roots,
            &Operation::Survey {
                path: library.path("A/B"),
                known: vec![library.path("A/B/01.flac")],
            },
            &[],
        );
        let OperationOutcome::Done {
            surveyed: Some(survey),
            note: None,
            ..
        } = outcome
        else {
            panic!("{outcome:?}");
        };
        assert!(!survey.truncated);
        let listed: Vec<(String, EntryKind, Option<Sha256>)> = survey
            .entries
            .iter()
            .map(|entry| {
                (
                    entry.path.clone(),
                    entry.kind,
                    entry.hashes.as_ref().map(|hashes| hashes.sha256),
                )
            })
            .collect();
        assert_eq!(
            listed,
            [
                (
                    library.path("A/B/.DS_Store"),
                    EntryKind::File,
                    Some(sha256(b"finder"))
                ),
                (library.path("A/B/link"), EntryKind::Link, None),
                (
                    library.path("A/B/rip.log"),
                    EntryKind::File,
                    Some(sha256(b"log"))
                ),
                (
                    library.path("A/B/scans/back.jpg"),
                    EntryKind::File,
                    Some(sha256(b"jpeg"))
                ),
            ]
        );
        assert_eq!(tree(&library.scratch.0), before);

        // A folder that isn't there is nothing to list; a file isn't a folder.
        let outcome = execute(
            &library.roots,
            &Operation::Survey {
                path: library.path("gone"),
                known: Vec::new(),
            },
            &[],
        );
        assert_eq!(
            outcome,
            OperationOutcome::surveyed(Survey::default(), Some("nothing there".to_owned()))
        );
        let outcome = execute(
            &library.roots,
            &Operation::Survey {
                path: library.path("A/B/rip.log"),
                known: Vec::new(),
            },
            &[],
        );
        assert_refused(&outcome, "isn't a directory");
    }

    /// Whichever folder is asked for first, that one or one inside it, what is
    /// in the way is named the same (#1410), and stays as it is.
    #[test]
    fn a_folder_that_cant_be_made_says_what_is_in_the_way() {
        let library = Library::new("exec-in-the-way");
        let file = library.file("A/File", b"not ours");
        let link = library.scratch.0.join("music/A/Link");
        std::os::unix::fs::symlink("gone", &link).unwrap();
        for (name, what) in [
            ("A/File", "isn't a directory"),
            ("A/Link", "is a symbolic link that leads nowhere"),
        ] {
            let said = format!("{} is there, and {what}", library.path(name));
            for path in [
                name.to_owned(),
                format!("{name}/CD1"),
                format!("{name}/CD1/scans"),
            ] {
                let operation = Operation::Mkdir {
                    path: library.path(&path),
                };
                let outcome = execute(&library.roots, &operation, &[]);
                assert_eq!(outcome, refused(said.clone()), "{path}");
            }
        }
        assert_eq!(fs::read(&file).unwrap(), b"not ours");
        assert_eq!(fs::read_link(&link).unwrap(), Path::new("gone"));
        assert!(!library.scratch.0.join("music/A/gone").exists());
    }

    #[test]
    fn a_survey_stops_listing_at_its_limit() {
        let library = Library::new("exec-survey-limit");
        for index in 0..=SURVEY_ENTRIES_MAX {
            library.file(&format!("A/{index:05}.txt"), b"x");
        }
        let outcome = execute(
            &library.roots,
            &Operation::Survey {
                path: library.path("A"),
                known: Vec::new(),
            },
            &[],
        );
        let OperationOutcome::Done {
            surveyed: Some(survey),
            ..
        } = outcome
        else {
            panic!("{outcome:?}");
        };
        assert!(survey.truncated);
        assert_eq!(survey.entries.len(), SURVEY_ENTRIES_MAX);
    }

    #[test]
    fn a_folder_kept_says_what_is_still_in_it() {
        let library = Library::new("exec-rmdir-remaining");
        library.file("A/z.txt", b"z");
        library.file("A/sub/a.txt", b"a");
        let outcome = execute(
            &library.roots,
            &Operation::Rmdir {
                path: library.path("A"),
            },
            &[],
        );
        assert_eq!(
            outcome,
            OperationOutcome::kept(
                "not empty, so kept",
                vec!["sub".to_owned(), "z.txt".to_owned()]
            )
        );
    }

    #[test]
    fn discarding_a_part_removes_that_file_and_nothing_else() {
        let library = Library::new("exec-discard-part");
        let discard = |transfer_file, to: String| {
            execute(
                &library.roots,
                &Operation::DiscardPart { transfer_file, to },
                &[],
            )
        };
        let part = library.file("A/.dsc-transfer-7.part", b"half");
        let others = [
            library.file("A/.dsc-transfer-77.part", b"another's half"),
            library.file("A/.dsc-transfer-7.part.txt", b"mine"),
            library.file("A/1.flac", b"what is there"),
        ];
        assert_eq!(
            discard(7, library.path("A/1.flac")),
            OperationOutcome::done(None)
        );
        assert!(!part.exists());
        let nothing = OperationOutcome::noted("nothing there");
        assert_eq!(discard(7, library.path("A/1.flac")), nothing);
        assert_eq!(discard(7, library.path("gone/1.flac")), nothing);

        // By that name, but no file of the Agent's.
        std::fs::create_dir(&part).unwrap();
        assert_eq!(discard(7, library.path("A/1.flac")), nothing);
        assert!(part.is_dir());
        std::fs::remove_dir(&part).unwrap();
        std::os::unix::fs::symlink(&others[2], &part).unwrap();
        assert_eq!(discard(7, library.path("A/1.flac")), nothing);
        assert!(part.is_symlink());

        let outside = library.scratch.file("elsewhere/.dsc-transfer-7.part", b"x");
        let elsewhere = format!("{}/elsewhere/1.flac", library.scratch.0.display());
        assert!(matches!(
            discard(7, elsewhere),
            OperationOutcome::Refused { .. }
        ));
        assert!(outside.exists() && others.iter().all(|file| file.exists()));
    }
}
