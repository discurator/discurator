//! The Agent's side of Rip sessions (`discurator_protocol::sessions`): what
//! is in each Drive, and the Rips running in them, one per Drive, several
//! Drives at once.
//!
//! A [`Ripper`] is a task of its own that outlives connections, since a Rip
//! carries on while the connection is down. The session (`session.rs`)
//! hands it each connection's outbox when it connects, and passes on the
//! server's commands and receipts. It:
//!
//! - **looks for discs** every [`Settings::poll`]: in every Drive the
//!   [`DriveSource`] has, whether the [`DiscSource`] has a disc. A new one
//!   is opened and its TOC and codes read (on a blocking thread), and
//!   reported as `disc`; one taken out is reported as none. A disc that
//!   can't be read (no audio) is reported as none too, and isn't tried
//!   again until it comes out. After each welcome it reports every Drive
//!   not ripping, which is how the server learns that a Rip it thought was
//!   running isn't (the Agent restarted).
//! - **rips** on `start_rip`: the disc must be the one the server names
//!   (same MusicBrainz disc ID), and the staging folder inside an allowed
//!   root (`library_roots`) or in the spool. The reader moves to the rip's
//!   thread (`rip::spawn`), with the checksums, MD5s and the FLAC encoder
//!   as its output (`staging`), while AccurateRip and CTDB are looked up.
//!   Progress goes out at most once a second per Drive.
//! - **reports**: a Rip that finishes writes its cue sheet and log beside
//!   the tracks and becomes a `rip` report, kept until the server's
//!   receipt says it is recorded or refused, and sent again after every
//!   welcome and, if the server failed to store it, every 30 seconds. One
//!   that is cancelled or fails removes what it staged and becomes a
//!   `rip_ended`, kept until a connection takes it.
//! - **trays**: `eject` and `load`, refused while the Drive rips.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use discurator_protocol::{
    AgentMessage, DiscReport, DriveTarget, InsertedDisc, Outcome, RipEndOutcome, RipEnded, RipLog,
    RipOutcome, RipPass, RipProgress, RipReceipt, RipReport, RipVerification, SpooledRip,
    StagedFiles, Staging, StartRip, TrackIsrc, Tray,
};
use tokio::sync::{mpsc, oneshot};

use crate::{
    checksums::{Checksummer, DiscChecksums},
    databases::{Answer, Databases, Lookups},
    disc::{Cancel, Codes, DiscReader, ReadError, Toc},
    discs::{DiscSource, DriveStatus},
    drives::DriveSource,
    library_roots::LibraryRoots,
    rip::{self, Finished, HTOA, Pass, RipError, RipOptions, RipPlan, TrackReport, speed},
    rip_log::{self, Live, Md5s, Ripping, Tracks},
    staging::{self, Encoder, Target},
    verify,
};

/// How long a report the server failed to store waits to be sent again.
const RETRY: Duration = Duration::from_secs(30);
/// How often a Rip's progress goes to the server, at most.
const PROGRESS_EVERY: Duration = Duration::from_secs(1);

/// What a [`Ripper`] works with.
pub struct Settings {
    pub drives: Arc<dyn DriveSource>,
    pub discs: Arc<dyn DiscSource>,
    pub library_roots: LibraryRoots,
    /// Where Rips for libraries elsewhere are staged.
    pub spool: PathBuf,
    pub databases: Databases,
    /// How often to look for discs.
    pub poll: Duration,
}

/// The handle of the task that runs the Rip sessions. Clones share it; it
/// stops when the last is dropped.
#[derive(Clone)]
pub struct Ripper {
    requests: mpsc::UnboundedSender<Request>,
    /// Its database lookups, which jobs checking an imported album's files
    /// use too.
    databases: Databases,
    spool: PathBuf,
}

enum Request {
    Connected(mpsc::UnboundedSender<AgentMessage>),
    Disconnected,
    Start(Box<StartRip>, oneshot::Sender<Outcome>),
    Cancel(DriveTarget, oneshot::Sender<Outcome>),
    Eject(DriveTarget, oneshot::Sender<Outcome>),
    Load(DriveTarget, oneshot::Sender<Outcome>),
    Detect(DriveTarget, oneshot::Sender<Outcome>),
    Receipt(RipReceipt),
}

impl Ripper {
    /// Start the task, on the current runtime.
    pub fn spawn(settings: Settings) -> Self {
        let (requests, receiver) = mpsc::unbounded_channel();
        let (internal, internal_receiver) = mpsc::unbounded_channel();
        let databases = settings.databases.clone();
        let spool = settings.spool.clone();
        let actor = Actor {
            settings,
            drives: BTreeMap::new(),
            names: BTreeMap::new(),
            outbox: None,
            internal,
            pending: Vec::new(),
            unsent: Vec::new(),
            trays: BTreeMap::new(),
            reported_trays: BTreeMap::new(),
        };
        tokio::spawn(actor.run(receiver, internal_receiver));
        Self {
            requests,
            databases,
            spool,
        }
    }

    /// Where it stages Rips for libraries on other Agents.
    pub fn spool(&self) -> &Path {
        &self.spool
    }

    /// The AccurateRip and CTDB lookups it rips with.
    pub fn databases(&self) -> &Databases {
        &self.databases
    }

    /// A connection is up: what it should hear goes to `outbox`.
    pub fn connected(&self, outbox: mpsc::UnboundedSender<AgentMessage>) {
        let _ = self.requests.send(Request::Connected(outbox));
    }

    /// The connection is gone.
    pub fn disconnected(&self) {
        let _ = self.requests.send(Request::Disconnected);
    }

    pub async fn start(&self, start: StartRip) -> Outcome {
        self.ask(|answer| Request::Start(Box::new(start), answer))
            .await
    }

    pub async fn cancel(&self, drive: DriveTarget) -> Outcome {
        self.ask(|answer| Request::Cancel(drive, answer)).await
    }

    pub async fn eject(&self, drive: DriveTarget) -> Outcome {
        self.ask(|answer| Request::Eject(drive, answer)).await
    }

    pub async fn load(&self, drive: DriveTarget) -> Outcome {
        self.ask(|answer| Request::Load(drive, answer)).await
    }

    /// Detect the Drive's features now and send them (#816): refused while
    /// it rips or opens a disc, and without a disc.
    pub async fn detect(&self, drive: DriveTarget) -> Outcome {
        self.ask(|answer| Request::Detect(drive, answer)).await
    }

    pub fn receipt(&self, receipt: RipReceipt) {
        let _ = self.requests.send(Request::Receipt(receipt));
    }

    async fn ask(&self, request: impl FnOnce(oneshot::Sender<Outcome>) -> Request) -> Outcome {
        let (answer, answered) = oneshot::channel();
        if self.requests.send(request(answer)).is_err() {
            return failed("the Agent is stopping");
        }
        answered
            .await
            .unwrap_or_else(|_| failed("the Agent is stopping"))
    }
}

fn failed(message: impl Into<String>) -> Outcome {
    Outcome::Failed {
        message: message.into(),
    }
}

/// What the task's own helpers tell it.
enum Internal {
    Opened {
        device: String,
        opened: Result<(Toc, Codes), ReadError>,
    },
    Progress(RipProgress),
    /// A running Rip's log so far (#762).
    Log(RipLog),
    Finished(Box<Done>),
}

/// A Rip that ended, with what it needs to be reported.
struct Done {
    device: String,
    start: StartRip,
    folder: PathBuf,
    reader: Box<dyn DiscReader>,
    md5s: Md5s,
    encoder: Encoder,
    /// Each track's report and the Rip's verification, or why it ended.
    result: Result<(Vec<TrackReport>, RipVerification), RipError>,
}

/// One Drive's disc. The device is open only while a disc is being opened
/// or ripped (#437): Linux's CD-ROM driver won't eject a device another fd
/// has open, and keeps its door locked meanwhile, so neither Eject nor the
/// drive's own button would open the tray.
enum Drive {
    Empty,
    /// A disc is being opened: its TOC and codes read.
    Opening,
    /// A disc is in, but has nothing to rip.
    Unreadable,
    /// A disc is in, read, and closed again.
    Disc(LoadedInfo),
    /// Its reader is with the Rip.
    Ripping {
        disc: LoadedInfo,
        cancel: Cancel,
    },
}

#[derive(Clone)]
struct LoadedInfo {
    toc: Toc,
    codes: Codes,
    inserted: InsertedDisc,
}

/// A report waiting for its receipt.
struct Pending {
    report: RipReport,
    /// When to send it again, after the server failed to store it.
    retry_at: Option<Instant>,
}

struct Actor {
    settings: Settings,
    drives: BTreeMap<String, Drive>,
    /// Each Drive's vendor and model, for the log.
    names: BTreeMap<String, String>,
    outbox: Option<mpsc::UnboundedSender<AgentMessage>>,
    internal: mpsc::UnboundedSender<Internal>,
    pending: Vec<Pending>,
    /// What no connection has taken yet: Rips that ended without a report.
    unsent: Vec<AgentMessage>,
    /// Each Drive's tray, as last looked at (#438).
    trays: BTreeMap<String, Tray>,
    /// Each Drive's tray as last reported, so a change is reported.
    reported_trays: BTreeMap<String, Tray>,
}

impl Actor {
    async fn run(
        mut self,
        mut requests: mpsc::UnboundedReceiver<Request>,
        mut internal: mpsc::UnboundedReceiver<Internal>,
    ) {
        let mut poll = tokio::time::interval(self.settings.poll);
        poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                request = requests.recv() => match request {
                    Some(request) => self.request(request).await,
                    None => break,
                },
                Some(message) = internal.recv() => self.internal(message),
                _ = poll.tick() => self.poll().await,
            }
        }
    }

    /// What is in `device` and its tray, as a report: every disc report
    /// says the tray, so the server always has it.
    fn disc_report(&mut self, device: &str, disc: Option<InsertedDisc>) -> AgentMessage {
        let tray = self.trays.get(device).copied().unwrap_or_default();
        self.reported_trays.insert(device.to_owned(), tray);
        AgentMessage::Disc(DiscReport {
            drive: DriveTarget::new(device),
            disc,
            tray: Some(tray),
        })
    }

    /// Send `message` on the connection, if there is one.
    fn send(&mut self, message: AgentMessage) -> bool {
        match &self.outbox {
            Some(outbox) if outbox.send(message).is_ok() => true,
            _ => {
                self.outbox = None;
                false
            }
        }
    }

    async fn request(&mut self, request: Request) {
        match request {
            Request::Connected(outbox) => {
                self.outbox = Some(outbox);
                let discs: Vec<(String, Option<InsertedDisc>)> = self
                    .drives
                    .iter()
                    .filter_map(|(device, drive)| {
                        let disc = match drive {
                            Drive::Empty | Drive::Unreadable => None,
                            Drive::Disc(info) => Some(info.inserted.clone()),
                            Drive::Opening | Drive::Ripping { .. } => return None,
                        };
                        Some((device.clone(), disc))
                    })
                    .collect();
                let reports: Vec<AgentMessage> = discs
                    .into_iter()
                    .map(|(device, disc)| self.disc_report(&device, disc))
                    .collect();
                for message in reports {
                    self.send(message);
                }
                for pending in &mut self.pending {
                    pending.retry_at = None;
                }
                let again: Vec<AgentMessage> = self
                    .pending
                    .iter()
                    .map(|pending| AgentMessage::Rip(pending.report.clone()))
                    .collect();
                for message in again {
                    self.send(message);
                }
                for message in std::mem::take(&mut self.unsent) {
                    if !self.send(message.clone()) {
                        self.unsent.push(message);
                    }
                }
            }
            Request::Disconnected => self.outbox = None,
            Request::Start(start, answer) => {
                let _ = answer.send(self.start(*start).await);
            }
            Request::Cancel(drive, answer) => {
                let outcome = match self.drives.get(&drive.device) {
                    Some(Drive::Ripping { cancel, .. }) => {
                        cancel.cancel();
                        Outcome::Succeeded
                    }
                    _ => failed(format!("{} isn't ripping", drive.device)),
                };
                let _ = answer.send(outcome);
            }
            Request::Eject(drive, answer) => {
                let _ = answer.send(self.tray(drive, true).await);
            }
            Request::Load(drive, answer) => {
                let _ = answer.send(self.tray(drive, false).await);
            }
            Request::Detect(drive, answer) => {
                let _ = answer.send(self.detect(drive).await);
            }
            Request::Receipt(receipt) => self.receipt(&receipt),
        }
    }

    async fn tray(&mut self, drive: DriveTarget, eject: bool) -> Outcome {
        match self.drives.get(&drive.device) {
            Some(Drive::Ripping { .. }) => {
                return failed(format!("{} is ripping: stop the Rip first", drive.device));
            }
            // Its reader has the device open, which the driver won't eject.
            Some(Drive::Opening) if eject => {
                return failed(format!(
                    "{} is reading the disc that went in: try again in a moment",
                    drive.device
                ));
            }
            _ => {}
        }
        let discs = self.settings.discs.clone();
        let device = drive.device.clone();
        let done = tokio::task::spawn_blocking(move || {
            if eject {
                discs.eject(&device)
            } else {
                discs.load(&device)
            }
        })
        .await
        .unwrap_or_else(|error| Err(error.to_string()));
        match done {
            Ok(()) => {
                // Say so now rather than at the next look: the disc is out
                // with the tray, and an empty Drive's tray moved (#438).
                let tray = if eject { Tray::Open } else { Tray::Closed };
                self.trays.insert(drive.device.clone(), tray);
                let state = self
                    .drives
                    .entry(drive.device.clone())
                    .or_insert(Drive::Empty);
                let came_out = eject && matches!(state, Drive::Disc(_) | Drive::Unreadable);
                if came_out {
                    *state = Drive::Empty;
                    tracing::info!(device = drive.device, "ejected");
                }
                if came_out || matches!(state, Drive::Empty) {
                    let report = self.disc_report(&drive.device, None);
                    self.send(report);
                }
                Outcome::Succeeded
            }
            Err(message) => {
                tracing::warn!(device = drive.device, eject, %message, "the tray didn't move");
                failed(message)
            }
        }
    }

    /// Detect again (#816): with the native engine, on a blocking thread,
    /// while nothing else has the Drive.
    async fn detect(&mut self, drive: DriveTarget) -> Outcome {
        let device = drive.device.clone();
        match self.drives.get(&device) {
            Some(Drive::Ripping { .. }) => {
                return failed(format!("{device} is ripping: detect again once it's done"));
            }
            Some(Drive::Opening) => {
                return failed(format!(
                    "{device} is reading the disc that went in: try again in a moment"
                ));
            }
            Some(Drive::Disc(_)) => {}
            _ => return failed(format!("{device} has no disc: detecting reads one")),
        }
        // Nothing else opens the Drive meanwhile: the Actor waits.
        let discs = self.settings.discs.clone();
        let detecting = device.clone();
        let detected = tokio::task::spawn_blocking(move || discs.detect(&detecting))
            .await
            .unwrap_or_else(|error| Err(ReadError::Drive(error.to_string())));
        match detected {
            Ok(features) => {
                tracing::info!(device, "detected the Drive's features again");
                self.send(AgentMessage::DriveFeatures(features));
                Outcome::Succeeded
            }
            Err(error) => {
                tracing::warn!(device, %error, "couldn't detect the Drive's features");
                failed(format!("couldn't detect {device}'s features: {error}"))
            }
        }
    }

    fn receipt(&mut self, receipt: &RipReceipt) {
        let Some(index) = self.pending.iter().position(|pending| {
            pending.report.disc_id == receipt.disc_id && pending.report.drive == receipt.drive
        }) else {
            tracing::debug!(
                disc = receipt.disc_id,
                "a receipt for no Rip waiting for one"
            );
            return;
        };
        match &receipt.outcome {
            RipOutcome::Recorded { rip_id } => {
                tracing::info!(
                    disc = receipt.disc_id,
                    rip = rip_id,
                    "the server recorded the Rip"
                );
                self.pending.remove(index);
            }
            RipOutcome::Refused { message } => {
                tracing::warn!(
                    disc = receipt.disc_id,
                    message,
                    "the server refused the Rip; its staged files stay where they are"
                );
                self.pending.remove(index);
            }
            RipOutcome::Failed { .. } | RipOutcome::Unknown => {
                tracing::warn!(
                    disc = receipt.disc_id,
                    outcome = ?receipt.outcome,
                    "the server didn't store the Rip; sending it again later"
                );
                self.pending[index].retry_at = Some(Instant::now() + RETRY);
            }
        }
    }

    /// Look at every Drive's disc, and send again what is due.
    async fn poll(&mut self) {
        let drives = self.settings.drives.clone();
        let discs = self.settings.discs.clone();
        let looked = tokio::task::spawn_blocking(move || {
            drives.drives().map(|found| {
                found
                    .into_iter()
                    .map(|drive| {
                        let status = discs.status(&drive.device);
                        (drive, status)
                    })
                    .collect::<Vec<_>>()
            })
        })
        .await;
        let found = match looked {
            Ok(Ok(found)) => found,
            Ok(Err(error)) => {
                tracing::debug!(error = format!("{error:#}"), "couldn't look for Drives");
                return;
            }
            Err(error) => {
                tracing::warn!(%error, "looking for discs panicked");
                return;
            }
        };
        let devices: Vec<&str> = found
            .iter()
            .map(|(drive, _)| drive.device.as_str())
            .collect();
        self.drives.retain(|device, drive| {
            devices.contains(&device.as_str()) || matches!(drive, Drive::Ripping { .. })
        });
        for (report, status) in &found {
            let device = report.device.clone();
            self.names.insert(
                device.clone(),
                format!("{} {} ({device})", report.vendor, report.model),
            );
            let status = status.as_ref().copied().unwrap_or(DriveStatus {
                disc: false,
                tray: Tray::Unknown,
            });
            let present = status.disc;
            self.trays.insert(device.clone(), status.tray);
            let drive = self.drives.entry(device.clone()).or_insert(Drive::Empty);
            let went_in = present && matches!(drive, Drive::Empty);
            let came_out = !present && matches!(drive, Drive::Disc(_) | Drive::Unreadable);
            let empty = matches!(drive, Drive::Empty);
            if went_in {
                *drive = Drive::Opening;
                self.open(device);
            } else if came_out {
                *drive = Drive::Empty;
                tracing::info!(device, "the disc came out");
                let report = self.disc_report(&device, None);
                self.send(report);
            } else if empty && self.reported_trays.get(&device) != Some(&status.tray) {
                // An empty Drive's tray opened or closed (#438).
                tracing::debug!(device, tray = ?status.tray, "the tray moved");
                let report = self.disc_report(&device, None);
                self.send(report);
            }
        }
        let now = Instant::now();
        let due: Vec<AgentMessage> = self
            .pending
            .iter_mut()
            .filter(|pending| pending.retry_at.is_some_and(|at| at <= now))
            .map(|pending| {
                pending.retry_at = None;
                AgentMessage::Rip(pending.report.clone())
            })
            .collect();
        for message in due {
            self.send(message);
        }
    }

    /// Read the TOC and codes of the disc in `device` on a blocking thread,
    /// and close it again: the device stays closed until a Rip opens it.
    fn open(&self, device: String) {
        let discs = self.settings.discs.clone();
        let internal = self.internal.clone();
        tokio::task::spawn_blocking(move || {
            let opened = discs.open(&device).and_then(|mut reader| {
                let toc = reader.toc()?;
                let codes = reader.codes(&toc)?;
                Ok((toc, codes))
            });
            let _ = internal.send(Internal::Opened { device, opened });
        });
    }

    fn internal(&mut self, message: Internal) {
        match message {
            Internal::Opened { device, opened } => self.opened(device, opened),
            Internal::Progress(progress) => {
                self.send(AgentMessage::RipProgress(progress));
            }
            Internal::Log(log) => {
                self.send(AgentMessage::RipLog(log));
            }
            Internal::Finished(done) => self.finished(*done),
        }
    }

    fn opened(&mut self, device: String, opened: Result<(Toc, Codes), ReadError>) {
        let Some(drive) = self.drives.get_mut(&device) else {
            return;
        };
        if !matches!(drive, Drive::Opening) {
            return;
        }
        let disc = match opened {
            Ok((toc, codes)) => {
                let inserted = inserted(&toc, &codes);
                tracing::info!(
                    device,
                    disc_id = inserted.musicbrainz_id,
                    tracks = inserted.tracks.len(),
                    "a disc went in"
                );
                *drive = Drive::Disc(LoadedInfo {
                    toc,
                    codes,
                    inserted: inserted.clone(),
                });
                Some(inserted)
            }
            // Gone again before it could be read: look next time.
            Err(ReadError::NoDisc) => {
                *drive = Drive::Empty;
                return;
            }
            Err(error) => {
                tracing::warn!(device, %error, "there is a disc that can't be ripped");
                *drive = Drive::Unreadable;
                None
            }
        };
        let report = self.disc_report(&device, disc);
        self.send(report);
    }

    /// Start the Rip `start` asks for, if it can: open the disc again, and
    /// rip it.
    async fn start(&mut self, start: StartRip) -> Outcome {
        let device = start.drive.device.clone();
        match self.drives.get(&device) {
            Some(Drive::Disc(info)) if info.inserted.musicbrainz_id == start.musicbrainz_id => {}
            Some(Drive::Disc(_)) => {
                return failed(format!(
                    "the disc in {device} isn't the one the server asked for: it has changed"
                ));
            }
            Some(Drive::Ripping { .. }) => return failed(format!("{device} is ripping already")),
            _ => return failed(format!("there is no disc in {device} to rip")),
        }
        let folder = match &start.staging {
            Staging::Library { root, name, .. } => {
                if !plain_name(name) {
                    return failed(format!("{name:?} isn't a folder name of its own"));
                }
                if let Err(error) = self.settings.library_roots.check(Path::new(root)) {
                    return failed(format!("can't stage in {root}: {error}"));
                }
                staging::folder(Target::Library(Path::new(root)), name)
            }
            Staging::Spool { name, .. } => {
                if !plain_name(name) {
                    return failed(format!("{name:?} isn't a folder name of its own"));
                }
                staging::folder(Target::Spool(&self.settings.spool), name)
            }
            Staging::Unknown => return failed("a staging this Agent doesn't know"),
        };
        // The device was closed once the disc was read. Opening it again
        // takes a moment, in which nothing else here happens, so the Drive
        // is as checked above when it is done.
        let discs = self.settings.discs.clone();
        let opening = device.clone();
        let settings = crate::disc::DriveSettings::of(start.reading.as_ref());
        let reader = tokio::task::spawn_blocking(move || {
            let mut reader = discs.open(&opening)?;
            let toc = reader.toc()?;
            reader.configure(&settings);
            reader.prepare()?;
            Ok::<_, ReadError>((reader, toc))
        })
        .await
        .unwrap_or_else(|error| Err(ReadError::Drive(error.to_string())));
        let mut reader = match reader {
            Ok((reader, toc)) if toc.musicbrainz_id() == start.musicbrainz_id => reader,
            Ok(_) => {
                return failed(format!(
                    "the disc in {device} isn't the one the server asked for: it has changed"
                ));
            }
            Err(error) => return failed(format!("can't open the disc in {device}: {error}")),
        };
        let encoder = match Encoder::new(&folder) {
            Ok(encoder) => encoder,
            Err(error) => return failed(format!("can't stage in {}: {error}", folder.display())),
        };
        let Some(Drive::Disc(info)) = self.drives.remove(&device) else {
            unreachable!("checked above");
        };
        let plan = RipPlan {
            toc: info.toc.clone(),
            read_offset: start.read_offset,
            tracks: start.tracks.clone(),
            options: options(&start),
        };
        let numbers = numbers(&plan);
        let databases = self.settings.databases.clone();
        let toc = info.toc.clone();
        let lookups = tokio::spawn(async move { databases.lookup(&toc).await });
        // The log so far, for the server while it rips (#762).
        let drive_name = self
            .names
            .get(&device)
            .cloned()
            .unwrap_or_else(|| device.clone());
        // What it detected now goes to the server, which sends it back with
        // the next Rip (#816).
        if let Some(mut detected) = reader.new_features() {
            detected.drive = DriveTarget::new(&device);
            self.send(AgentMessage::DriveFeatures(detected));
        }
        let engine = reader.engine();
        let features = reader.drive_features();
        let ripping = Ripping {
            drive: &drive_name,
            engine: &engine,
            features: &features,
            read_offset: start.read_offset,
            options: &plan.options,
        };
        let live = Live::new(
            rip_log::head(&ripping, &info.toc, &info.codes),
            plan.options.chunk_sectors,
        );
        let output = (
            Checksummer::new(&info.toc),
            (Md5s::default(), (encoder, live.clone())),
        );
        let handle = rip::spawn(reader, plan, output);
        let cancel = handle.canceller();
        tracing::info!(
            device,
            disc = start.disc_id,
            folder = %folder.display(),
            read_offset = start.read_offset,
            "ripping"
        );
        self.drives
            .insert(device.clone(), Drive::Ripping { disc: info, cancel });
        let internal = self.internal.clone();
        tokio::spawn(async move {
            let mut progress = handle.progress();
            let mut last: Option<(u8, Pass, Instant)> = None;
            while progress.changed().await.is_ok() {
                let Some(now) = *progress.borrow_and_update() else {
                    continue;
                };
                let due = match last {
                    Some((track, pass, at)) => {
                        track != now.track || pass != now.pass || at.elapsed() >= PROGRESS_EVERY
                    }
                    None => true,
                };
                if !due {
                    continue;
                }
                last = Some((now.track, now.pass, Instant::now()));
                let tracks_done = numbers
                    .iter()
                    .position(|&number| number == now.track)
                    .unwrap_or(0);
                if let Some(log) = live.changed_log() {
                    let _ = internal.send(Internal::Log(RipLog {
                        drive: start.drive.clone(),
                        disc_id: start.disc_id,
                        log,
                    }));
                }
                let (read_errors, reread_sectors) = live.counts();
                let _ = internal.send(Internal::Progress(RipProgress {
                    drive: start.drive.clone(),
                    disc_id: start.disc_id,
                    track: now.track,
                    pass: match now.pass {
                        Pass::Test => RipPass::Test,
                        Pass::Copy => RipPass::Copy,
                        Pass::Reread => RipPass::Reread,
                    },
                    done: now.done,
                    total: now.total,
                    tracks_done: tracks_done as u32,
                    tracks_total: numbers.len() as u32,
                    read_errors: Some(read_errors),
                    reread_sectors: Some(reread_sectors),
                }));
            }
            let Finished {
                reader,
                output: (checksummer, (md5s, (encoder, _live))),
                result,
            } = handle.finish().await;
            // The last track's part of the log, which no progress after it
            // carries: once every output has had it, ahead of the report.
            if let Some(log) = live.changed_log() {
                let _ = internal.send(Internal::Log(RipLog {
                    drive: start.drive.clone(),
                    disc_id: start.disc_id,
                    log,
                }));
            }
            let lookups = lookups.await.unwrap_or_else(|error| {
                let failed = Answer::Failed(format!("the lookup failed: {error}"));
                Lookups {
                    accuraterip: failed.clone(),
                    ctdb: failed,
                }
            });
            // Off the runtime: AccurateRip v2 at a pressing offset reads the
            // tracks back from their files (#673).
            let (encoder, result) = match result {
                Ok(reports) => {
                    let folder = folder.clone();
                    tokio::task::spawn_blocking(move || {
                        let verification =
                            verified(&checksummer.finish(), &lookups, &folder, &encoder);
                        (encoder, Ok((reports, verification)))
                    })
                    .await
                    .unwrap_or_else(|error| std::panic::resume_unwind(error.into_panic()))
                }
                Err(error) => (encoder, Err(error)),
            };
            let _ = internal.send(Internal::Finished(Box::new(Done {
                device,
                start,
                folder,
                reader,
                md5s,
                encoder,
                result,
            })));
        });
        Outcome::Succeeded
    }

    /// A Rip ended: report it, or that it didn't make it.
    fn finished(&mut self, done: Done) {
        let Done {
            device,
            start,
            folder,
            reader,
            md5s,
            encoder,
            result,
        } = done;
        let info = match self.drives.remove(&device) {
            Some(Drive::Ripping { disc, .. }) => disc,
            _ => unreachable!("only a ripping Drive finishes"),
        };
        let drive_name = self
            .names
            .get(&device)
            .cloned()
            .unwrap_or_else(|| device.clone());
        let ended = |outcome| {
            AgentMessage::RipEnded(RipEnded {
                drive: start.drive.clone(),
                disc_id: start.disc_id,
                outcome,
            })
        };
        let message = match result {
            Ok((reports, verification)) => {
                let files: BTreeMap<u8, String> = encoder
                    .tracks()
                    .iter()
                    .map(|track| (track.number, track.file.clone()))
                    .collect();
                let tracks = Tracks {
                    reports: &reports,
                    md5s: &md5s.0,
                    files: &files,
                };
                let options = options(&start);
                let engine = reader.engine();
                let features = reader.drive_features();
                let ripping = Ripping {
                    drive: &drive_name,
                    engine: &engine,
                    features: &features,
                    read_offset: start.read_offset,
                    options: &options,
                };
                let log = rip_log::log(&ripping, &info.toc, &info.codes, &tracks, &verification);
                let cue = staging::cue_sheet(&info.toc, &info.codes, encoder.tracks());
                match staging::write_extras(&folder, &cue, &log) {
                    Ok(extras) => {
                        let staged = match &start.staging {
                            Staging::Library {
                                media_library_id, ..
                            } => Some(StagedFiles {
                                media_library_id: *media_library_id,
                                folder: folder.to_string_lossy().into_owned(),
                                tracks: encoder.tracks().to_vec(),
                                extras: extras.clone(),
                            }),
                            _ => None,
                        };
                        let spooled = match &start.staging {
                            Staging::Spool {
                                name,
                                media_library_id: Some(media_library_id),
                            } => Some(SpooledRip {
                                media_library_id: *media_library_id,
                                name: name.clone(),
                                folder: folder.to_string_lossy().into_owned(),
                                tracks: encoder.tracks().to_vec(),
                                extras: extras.clone(),
                            }),
                            _ => None,
                        };
                        tracing::info!(
                            device,
                            disc = start.disc_id,
                            verdict = ?verification.verdict,
                            "ripped"
                        );
                        let report = RipReport {
                            disc_id: start.disc_id,
                            drive: start.drive.clone(),
                            read_offset: start.read_offset,
                            verification,
                            log,
                            staged,
                            spooled,
                            read_rates: speed::read_rates(&reports),
                        };
                        self.pending.push(Pending {
                            report: report.clone(),
                            retry_at: None,
                        });
                        AgentMessage::Rip(report)
                    }
                    Err(error) => {
                        remove_staged(&folder, &encoder);
                        ended(RipEndOutcome::Failed {
                            message: format!(
                                "couldn't write the cue sheet and log in {}: {error}",
                                folder.display()
                            ),
                        })
                    }
                }
            }
            Err(error) => {
                remove_staged(&folder, &encoder);
                tracing::info!(device, disc = start.disc_id, %error, "the Rip ended");
                ended(match error {
                    RipError::Cancelled => RipEndOutcome::Cancelled,
                    error => RipEndOutcome::Failed {
                        message: error.to_string(),
                    },
                })
            }
        };
        // The disc is still in, and can be ripped again. Its device is
        // closed, so the tray can open (#437).
        drop(reader);
        self.drives.insert(device, Drive::Disc(info));
        let is_report = matches!(message, AgentMessage::Rip(_));
        if !self.send(message.clone()) && !is_report {
            self.unsent.push(message);
        }
    }
}

/// The Rip's verification: its checksums against the databases' answers,
/// with AccurateRip v2 at a pressing offset worked out from the tracks'
/// FLAC files in `folder`, read back, when another match found one (#673).
fn verified(
    checksums: &DiscChecksums,
    lookups: &Lookups,
    folder: &Path,
    encoder: &Encoder,
) -> RipVerification {
    verify::verify_with(checksums, lookups, |track| {
        let staged = encoder
            .tracks()
            .iter()
            .find(|staged| staged.number == track.number)?;
        match crate::check::decode(&folder.join(&staged.file)) {
            Ok(audio) => Some(std::borrow::Cow::Owned(audio)),
            Err(why) => {
                tracing::warn!(
                    track = track.number,
                    file = staged.file,
                    why,
                    "couldn't read a track back for AccurateRip v2 at a pressing offset"
                );
                None
            }
        }
    })
}

/// What the Agent reports of a disc.
fn inserted(toc: &Toc, codes: &Codes) -> InsertedDisc {
    InsertedDisc {
        musicbrainz_id: toc.musicbrainz_id(),
        toc: toc.musicbrainz_toc(),
        tracks: toc.audio_tracks().map(|track| track.number).collect(),
        htoa_sectors: toc.htoa().map(|htoa| htoa.len() as u32),
        mcn: codes.mcn.clone(),
        isrcs: codes
            .isrcs
            .iter()
            .map(|(&track, isrc)| TrackIsrc {
                track,
                isrc: isrc.clone(),
            })
            .collect(),
        cd_text: codes.cd_text.as_ref().map(cd_text),
    }
}

/// A disc's CD-TEXT, as the protocol has it.
fn cd_text(text: &crate::disc::CdText) -> discurator_protocol::CdText {
    let fields = |fields: &crate::disc::CdTextFields| discurator_protocol::CdTextFields {
        title: fields.title.clone(),
        performer: fields.performer.clone(),
        songwriter: fields.songwriter.clone(),
        composer: fields.composer.clone(),
    };
    discurator_protocol::CdText {
        album: fields(&text.album),
        tracks: text
            .tracks
            .iter()
            .map(|(&track, text)| discurator_protocol::TrackCdText {
                track,
                fields: fields(text),
            })
            .collect(),
    }
}

/// The tracks `plan` rips, as `rip::rip` takes them.
/// What a Rip session rips with: the Drive's read settings and usual rates
/// as the server sent them, or the defaults from a server that sends none.
/// A setting this Agent can't use is left at its default, with a warning.
fn options(start: &StartRip) -> RipOptions {
    let mut options = RipOptions::default();
    let Some(reading) = &start.reading else {
        return options;
    };
    match reading.speed.parse() {
        Ok(speed) => options.speed = speed,
        Err(error) => tracing::warn!(
            speed = reading.speed,
            "the server asked for a read speed this Agent doesn't know ({error}): asking for {}",
            options.speed
        ),
    }
    options.slow.below_percent = reading
        .slow_below_percent
        .filter(|percent| (1..=100).contains(percent));
    options.slow.below = reading
        .slow_below_times
        .filter(|times| times.is_finite() && *times > 0.0);
    options.slow.usual = reading
        .usual
        .iter()
        .filter(|band| band.start < band.end && band.times.is_finite() && band.times > 0.0)
        .copied()
        .collect();
    options
}

fn numbers(plan: &RipPlan) -> Vec<u8> {
    if plan.tracks.is_empty() {
        plan.toc
            .htoa()
            .map(|_| HTOA)
            .into_iter()
            .chain(plan.toc.audio_tracks().map(|track| track.number))
            .collect()
    } else {
        plan.tracks.clone()
    }
}

/// Remove what a Rip that didn't make it staged: its tracks, and its
/// folder if that leaves it empty.
fn remove_staged(folder: &Path, encoder: &Encoder) {
    for track in encoder.tracks() {
        let _ = std::fs::remove_file(folder.join(&track.file));
    }
    let _ = std::fs::remove_dir(folder);
}

/// One level of a path: not empty, `.` or `..`, without `/` or NUL.
fn plain_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\0'])
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use discurator_protocol::{DriveReport, Verdict};

    use super::*;
    use crate::{
        databases::tests::{Answers, FakeDatabases},
        disc::fake::tests::{Fixture, TempDir},
        discs::FakeDiscs,
    };

    struct TwoDrives;

    impl DriveSource for TwoDrives {
        fn drives(&self) -> anyhow::Result<Vec<DriveReport>> {
            Ok(["/dev/sr0", "/dev/sr1"]
                .into_iter()
                .map(|device| DriveReport {
                    device: device.to_owned(),
                    vendor: "TEST".to_owned(),
                    model: "Drive".to_owned(),
                    serial: None,
                    port: None,
                })
                .collect())
        }
    }

    struct World {
        ripper: Ripper,
        discs: FakeDiscs,
        root: TempDir,
        _databases: FakeDatabases,
    }

    async fn world(name: &str) -> World {
        world_with(name, Answers::default()).await
    }

    /// A world whose databases answer `answers`.
    async fn world_with(name: &str, answers: Answers) -> World {
        let root = TempDir::new(name);
        let databases = FakeDatabases::start(answers).await;
        let discs = FakeDiscs::default();
        let ripper = Ripper::spawn(Settings {
            drives: Arc::new(TwoDrives),
            discs: Arc::new(discs.clone()),
            library_roots: LibraryRoots::new(vec![root.0.clone()]).unwrap(),
            spool: root.0.join("spool"),
            databases: Databases::new(databases.endpoints()).unwrap(),
            poll: Duration::from_millis(20),
        });
        World {
            ripper,
            discs,
            root,
            _databases: databases,
        }
    }

    async fn next(inbox: &mut mpsc::UnboundedReceiver<AgentMessage>) -> AgentMessage {
        tokio::time::timeout(Duration::from_secs(20), inbox.recv())
            .await
            .expect("a message in time")
            .expect("the ripper is running")
    }

    /// The next message that isn't progress, or the log so far.
    async fn next_not_progress(inbox: &mut mpsc::UnboundedReceiver<AgentMessage>) -> AgentMessage {
        loop {
            match next(inbox).await {
                AgentMessage::RipProgress(_) | AgentMessage::RipLog(_) => {}
                other => return other,
            }
        }
    }

    fn start(world: &World, device: &str, disc: &InsertedDisc, library: i64) -> StartRip {
        StartRip {
            drive: DriveTarget::new(device),
            disc_id: library * 10,
            read_offset: 0,
            musicbrainz_id: disc.musicbrainz_id.clone(),
            staging: Staging::Library {
                media_library_id: library,
                root: world.root.0.to_str().unwrap().to_owned(),
                name: format!("rip-{library}"),
            },
            tracks: Vec::new(),
            reading: None,
        }
    }

    #[test]
    fn a_rip_session_reads_as_the_server_says_or_by_the_defaults() {
        let start_with = |reading| StartRip {
            drive: DriveTarget::new("/dev/sr0"),
            disc_id: 1,
            read_offset: 0,
            musicbrainz_id: String::new(),
            staging: Staging::Spool {
                name: "rip".to_owned(),
                media_library_id: None,
            },
            tracks: Vec::new(),
            reading,
        };
        assert_eq!(options(&start_with(None)), RipOptions::default());
        let usual = discurator_protocol::UsualRate {
            start: 0,
            end: 22_500,
            times: 7.0,
        };
        let options = options(&start_with(Some(discurator_protocol::Reading {
            speed: "24".to_owned(),
            slow_below_percent: Some(60),
            slow_below_times: None,
            usual: vec![
                usual,
                // Nothing this Agent can use.
                discurator_protocol::UsualRate {
                    start: 30_000,
                    end: 20_000,
                    times: 9.0,
                },
            ],
            ..Default::default()
        })));
        assert_eq!(options.speed, crate::disc::Speed::Times(24));
        assert_eq!(options.slow.below_percent, Some(60));
        assert_eq!(options.slow.below, None);
        assert_eq!(options.slow.usual, [usual]);
        // A speed from a newer server: the default.
        let newer = super::options(&start_with(Some(discurator_protocol::Reading {
            speed: "fastest-ever".to_owned(),
            slow_below_percent: Some(101),
            slow_below_times: Some(f64::NAN),
            usual: Vec::new(),
            ..Default::default()
        })));
        assert_eq!(newer.speed, crate::disc::Speed::Maximum);
        assert_eq!(newer.slow.below_percent, None);
        assert_eq!(newer.slow.below, None);
    }

    /// Rip what is in /dev/sr0 as `library`'s, reading as `reading` says:
    /// the features the Agent sent meanwhile, if any, and the Rip's log.
    async fn rip_reading(
        world: &World,
        inbox: &mut mpsc::UnboundedReceiver<AgentMessage>,
        disc: &InsertedDisc,
        library: i64,
        reading: Option<discurator_protocol::Reading>,
    ) -> (Option<discurator_protocol::DriveFeatures>, String) {
        let mut rip = start(world, "/dev/sr0", disc, library);
        rip.reading = reading;
        assert_eq!(world.ripper.start(rip.clone()).await, Outcome::Succeeded);
        let mut features = None;
        loop {
            match next_not_progress(inbox).await {
                AgentMessage::DriveFeatures(sent) => features = Some(sent),
                AgentMessage::Rip(report) => {
                    world.ripper.receipt(RipReceipt {
                        disc_id: report.disc_id,
                        drive: report.drive.clone(),
                        outcome: RipOutcome::Recorded { rip_id: library },
                    });
                    return (features, report.log);
                }
                other => panic!("{other:?}"),
            }
        }
    }

    fn line<'a>(log: &'a str, label: &str) -> &'a str {
        log.lines()
            .find(|line| line.starts_with(label))
            .unwrap_or_else(|| panic!("no {label} in {log}"))
    }

    #[tokio::test]
    async fn the_native_engine_detects_when_it_must_and_obeys_the_overrides() {
        use discurator_drive::sim::Profile;
        use discurator_protocol::{C2Setting, CacheSetting, Reading};
        let world = world("ripping-features").await;
        let fixture = Fixture::new("ripping-features-disc", 0, &[30, 20]);
        world
            .discs
            .insert_native("/dev/sr0", fixture.disc.clone(), Profile::good());
        let (outbox, mut inbox) = mpsc::unbounded_channel();
        world.ripper.connected(outbox);
        let disc = loop {
            if let AgentMessage::Disc(report) = next(&mut inbox).await
                && let Some(disc) = report.disc
            {
                break disc;
            }
        };

        // Nothing stored: it detects, and sends what it found.
        let (sent, log) = rip_reading(&world, &mut inbox, &disc, 1, None).await;
        let sent = sent.expect("the features");
        assert_eq!(sent.drive, DriveTarget::new("/dev/sr0"));
        assert_eq!(sent.engine, "native");
        assert_eq!(
            (sent.vendor.as_str(), sent.firmware.as_str()),
            ("SIMUL", "1.00")
        );
        assert_eq!(sent.accurate_stream, Some(true));
        assert!(sent.c2.unwrap().supported);
        // So short a disc can't be timed: taken as 4 MiB.
        assert!(!sent.cache.unwrap().sure);
        assert!(line(&log, "Engine: native").contains("discurator-drive"));
        assert!(
            line(&log, "Cache: not sure").ends_with("(detected)"),
            "{log}"
        );
        assert!(
            line(&log, "C2 pointers: yes").ends_with("(detected)"),
            "{log}"
        );
        assert_eq!(
            line(&log, "Overread: "),
            "Overread: none (detected): what a read offset puts outside the disc is silence"
        );
        assert_eq!(sent.overread, Some(Default::default()));

        // Stored, for this drive, but not sure: detected again, and sent
        // again (#923).
        let stored = |features: &discurator_protocol::DriveFeatures| Reading {
            features: Some(Box::new(features.clone())),
            ..Default::default()
        };
        let (again, log) = rip_reading(&world, &mut inbox, &disc, 2, Some(stored(&sent))).await;
        assert_eq!(again.as_ref(), Some(&sent));
        assert!(line(&log, "Cache: ").ends_with("(detected)"), "{log}");
        // Stored and sure: used, not detected again.
        let mut sent = sent;
        if let Some(cache) = &mut sent.cache {
            cache.sure = true;
        }
        let (again, log) = rip_reading(&world, &mut inbox, &disc, 9, Some(stored(&sent))).await;
        assert_eq!(again, None);
        assert!(
            line(&log, "Cache: ").ends_with("(detected before)"),
            "{log}"
        );

        // Stored for other firmware: detected again.
        let older = discurator_protocol::DriveFeatures {
            firmware: "0.99".to_owned(),
            ..sent.clone()
        };
        let (again, _) = rip_reading(&world, &mut inbox, &disc, 3, Some(stored(&older))).await;
        assert_eq!(
            again.map(|features| features.firmware),
            Some("1.00".to_owned())
        );

        // Set by hand: nothing detected, and the log says so.
        let by_hand = Reading {
            cache: Some(CacheSetting::Size { kib: 2048 }),
            c2: Some(C2Setting::Off),
            ..stored(&sent)
        };
        let (again, log) = rip_reading(&world, &mut inbox, &disc, 4, Some(by_hand)).await;
        assert_eq!(again, None);
        assert_eq!(
            line(&log, "Cache: "),
            "Cache: about 2048 KiB, FUA doesn't empty it (set by hand)"
        );
        assert!(
            line(&log, "C2 pointers: ").ends_with("not used (set by hand)"),
            "{log}"
        );
        let none = Reading {
            cache: Some(CacheSetting::None),
            ..Default::default()
        };
        let (_, log) = rip_reading(&world, &mut inbox, &disc, 5, Some(none)).await;
        assert_eq!(line(&log, "Cache: "), "Cache: none (set by hand)");

        // Detect again: refused without a disc, and while it rips.
        let refused = world.ripper.detect(DriveTarget::new("/dev/sr1")).await;
        assert!(
            matches!(&refused, Outcome::Failed { message } if message.contains("no disc")),
            "{refused:?}"
        );
        assert_eq!(
            world.ripper.detect(DriveTarget::new("/dev/sr0")).await,
            Outcome::Succeeded
        );
        let AgentMessage::DriveFeatures(detected) = next_not_progress(&mut inbox).await else {
            panic!("the features detected again");
        };
        assert_eq!(detected.drive, DriveTarget::new("/dev/sr0"));
        let mut rip = start(&world, "/dev/sr0", &disc, 6);
        rip.reading = Some(stored(&sent));
        assert_eq!(world.ripper.start(rip).await, Outcome::Succeeded);
        let refused = world.ripper.detect(DriveTarget::new("/dev/sr0")).await;
        assert!(
            matches!(&refused, Outcome::Failed { message } if message.contains("ripping")),
            "{refused:?}"
        );
    }

    #[tokio::test]
    async fn two_drives_rip_at_once_and_their_reports_wait_for_receipts() {
        let world = world("ripping-two").await;
        let one = Fixture::new("ripping-one", 0, &[30, 20]);
        let two = Fixture::new("ripping-two-disc", 5, &[25]);
        world.discs.insert("/dev/sr0", one.disc.clone());
        world.discs.insert("/dev/sr1", two.disc.clone());
        let (outbox, mut inbox) = mpsc::unbounded_channel();
        world.ripper.connected(outbox);

        let mut inserted = BTreeMap::new();
        while inserted.len() < 2 {
            let AgentMessage::Disc(report) = next(&mut inbox).await else {
                panic!("a disc report first");
            };
            inserted.insert(report.drive.device, report.disc.expect("a disc"));
        }
        let first = &inserted["/dev/sr0"];
        assert_eq!(first.tracks, [1, 2]);
        assert_eq!(first.mcn.as_deref(), Some("1234567890128"));
        assert_eq!(inserted["/dev/sr1"].htoa_sectors, Some(5));

        // A changed disc, or another root, isn't ripped.
        let mut changed = start(&world, "/dev/sr0", first, 1);
        changed.musicbrainz_id = "x".repeat(28);
        assert!(matches!(
            world.ripper.start(changed).await,
            Outcome::Failed { .. }
        ));
        let mut outside = start(&world, "/dev/sr0", first, 1);
        outside.staging = Staging::Library {
            media_library_id: 1,
            root: "/elsewhere".to_owned(),
            name: "rip-1".to_owned(),
        };
        assert!(matches!(
            world.ripper.start(outside).await,
            Outcome::Failed { .. }
        ));

        let a = start(&world, "/dev/sr0", first, 1);
        let b = start(&world, "/dev/sr1", &inserted["/dev/sr1"], 2);
        assert_eq!(world.ripper.start(a.clone()).await, Outcome::Succeeded);
        assert_eq!(world.ripper.start(b.clone()).await, Outcome::Succeeded);

        let mut reports = BTreeMap::new();
        let mut progressed = Vec::new();
        let mut logs: BTreeMap<String, String> = BTreeMap::new();
        while reports.len() < 2 {
            match next(&mut inbox).await {
                AgentMessage::RipProgress(progress) => progressed.push(progress.drive.device),
                AgentMessage::RipLog(log) => {
                    // Each one grows the last (#762).
                    if let Some(last) = logs.get(&log.drive.device) {
                        assert!(log.log.starts_with(last.as_str()));
                    }
                    logs.insert(log.drive.device, log.log);
                }
                AgentMessage::Rip(report) => {
                    reports.insert(report.drive.device.clone(), report);
                }
                other => panic!("{other:?}"),
            }
        }
        assert!(progressed.iter().any(|device| device == "/dev/sr0"));
        assert!(progressed.iter().any(|device| device == "/dev/sr1"));
        // The last log so far, ahead of the report: every track, without the
        // matches the report's log adds.
        let last = &logs["/dev/sr0"];
        assert!(last.starts_with("Discurator rip log\n"), "{last}");
        assert!(last.contains("track 01: 01.flac, MD5 "), "{last}");
        assert!(last.contains("track 02: 02.flac, MD5 "), "{last}");
        assert!(!last.contains("verdict:"), "{last}");
        assert!(
            reports["/dev/sr0"]
                .log
                .starts_with(last.lines().next().unwrap())
        );
        let report = &reports["/dev/sr0"];
        assert_eq!(report.disc_id, 10);
        assert_eq!(report.verification.verdict, Verdict::Secure);
        assert!(
            report.log.starts_with("Discurator rip log\n"),
            "{}",
            report.log
        );
        assert!(report.log.contains("Drive: TEST Drive (/dev/sr0)\n"));
        let staged = report.staged.as_ref().expect("staged");
        assert_eq!(staged.media_library_id, 1);
        let folder = PathBuf::from(&staged.folder);
        assert_eq!(folder, world.root.0.join(".discurator-staging/rip-1"));
        let files: Vec<&str> = staged
            .tracks
            .iter()
            .map(|track| track.file.as_str())
            .collect();
        assert_eq!(files, ["01.flac", "02.flac"]);
        for track in &staged.tracks {
            assert_eq!(
                crate::files::hash(&folder.join(&track.file)).unwrap(),
                track.hashes
            );
        }
        let extras: Vec<&str> = staged
            .extras
            .iter()
            .map(|extra| extra.file.as_str())
            .collect();
        assert_eq!(extras, ["rip.cue", "rip.log"]);
        // The hidden track one of the second disc isn't staged.
        let other = reports["/dev/sr1"].staged.as_ref().unwrap();
        assert_eq!(other.tracks.len(), 1);

        // Recorded, the first is done with; the second is sent again on the
        // next connection, with what is in the Drives.
        world.ripper.receipt(RipReceipt {
            disc_id: 10,
            drive: a.drive.clone(),
            outcome: RipOutcome::Recorded { rip_id: 1 },
        });
        world.ripper.disconnected();
        let (outbox, mut inbox) = mpsc::unbounded_channel();
        world.ripper.connected(outbox);
        let mut again = Vec::new();
        for _ in 0..3 {
            match next_not_progress(&mut inbox).await {
                AgentMessage::Disc(report) => again.push(format!("disc {}", report.drive.device)),
                AgentMessage::Rip(report) => again.push(format!("rip {}", report.drive.device)),
                other => panic!("{other:?}"),
            }
        }
        again.sort();
        assert_eq!(again, ["disc /dev/sr0", "disc /dev/sr1", "rip /dev/sr1"]);
        // The disc can be ripped again, and the tray opened.
        assert_eq!(
            world.ripper.eject(a.drive.clone()).await,
            Outcome::Succeeded
        );
        let AgentMessage::Disc(report) = next_not_progress(&mut inbox).await else {
            panic!("the disc coming out");
        };
        assert_eq!(report.drive.device, "/dev/sr0");
        assert_eq!(report.disc, None);
    }

    #[tokio::test]
    async fn accuraterip_v2_is_checked_at_another_pressings_offset_from_the_files() {
        // CTDB has another pressing, 103 samples earlier, and AccurateRip
        // only that pressing's v2s: the files are read back to check v2
        // there (#673).
        let fixture = Fixture::new("ripping-v2-shift", 0, &[30, 20, 25]);
        let toc = fixture.reader().toc().unwrap();
        let earlier = crate::verify::tests::published(&fixture, &toc, -103);
        let (accuraterip, ctdb) = crate::databases::tests::paths(&toc);
        let v2: Vec<(u8, u32)> = earlier.iter().map(|track| (6, track.1)).collect();
        let crcs: Vec<u32> = earlier.iter().map(|track| track.2).collect();
        let answers = Answers::default()
            .with(
                accuraterip,
                axum::http::StatusCode::OK,
                crate::databases::tests::accuraterip_answer(&toc, &[v2]),
            )
            .with(
                ctdb,
                axum::http::StatusCode::OK,
                crate::databases::tests::ctdb_answer(&[(4, crcs)]),
            );
        let world = world_with("ripping-v2-shift", answers).await;
        world.discs.insert("/dev/sr0", fixture.disc.clone());
        let (outbox, mut inbox) = mpsc::unbounded_channel();
        world.ripper.connected(outbox);
        let disc = loop {
            if let AgentMessage::Disc(report) = next(&mut inbox).await
                && report.drive.device == "/dev/sr0"
                && let Some(disc) = report.disc
            {
                break disc;
            }
        };
        let start = start(&world, "/dev/sr0", &disc, 1);
        assert_eq!(world.ripper.start(start).await, Outcome::Succeeded);
        let AgentMessage::Rip(report) = next_not_progress(&mut inbox).await else {
            panic!("a Rip");
        };
        assert_eq!(report.verification.verdict, Verdict::Accurate);
        for track in &report.verification.tracks {
            assert_eq!(
                track.accuraterip,
                discurator_protocol::TrackMatch::Matched {
                    confidence: 6,
                    offset: -103
                },
                "track {}",
                track.number
            );
        }
        assert!(report.log.contains("-103"), "{}", report.log);
    }

    #[tokio::test]
    async fn a_cancelled_rip_removes_what_it_staged() {
        let world = world("ripping-cancel").await;
        let big = Fixture::new("ripping-big", 0, &[3000, 3000, 3000]);
        world.discs.insert("/dev/sr0", big.disc.clone());
        let (outbox, mut inbox) = mpsc::unbounded_channel();
        world.ripper.connected(outbox);
        let disc = loop {
            if let AgentMessage::Disc(DiscReport {
                drive,
                disc: Some(disc),
                ..
            }) = next(&mut inbox).await
                && drive.device == "/dev/sr0"
            {
                break disc;
            }
        };
        // Read and closed again: nothing holds the device until the Rip.
        assert_eq!(world.discs.held("/dev/sr0"), 0);
        let rip = start(&world, "/dev/sr0", &disc, 1);
        assert_eq!(world.ripper.start(rip.clone()).await, Outcome::Succeeded);
        assert_eq!(world.discs.held("/dev/sr0"), 1);
        assert!(matches!(
            world.ripper.eject(rip.drive.clone()).await,
            Outcome::Failed { .. }
        ));
        assert_eq!(
            world.ripper.cancel(rip.drive.clone()).await,
            Outcome::Succeeded
        );
        let AgentMessage::RipEnded(ended) = next_not_progress(&mut inbox).await else {
            panic!("the Rip ending");
        };
        assert_eq!(ended.outcome, RipEndOutcome::Cancelled);
        assert_eq!(ended.disc_id, 10);
        assert!(!world.root.0.join(".discurator-staging/rip-1").exists());
        // Nothing is ripping now.
        assert!(matches!(
            world.ripper.cancel(rip.drive.clone()).await,
            Outcome::Failed { .. }
        ));
        // And nothing holds the device, so the tray opens (#437).
        assert_eq!(world.discs.held("/dev/sr0"), 0);
        assert_eq!(
            world.ripper.eject(rip.drive.clone()).await,
            Outcome::Succeeded
        );
        assert!(world.discs.ejected("/dev/sr0"));
        let AgentMessage::Disc(report) = next_not_progress(&mut inbox).await else {
            panic!("the disc coming out");
        };
        assert_eq!(report.disc, None);
    }

    #[tokio::test]
    async fn a_disc_that_went_in_ejects_before_any_rip_and_a_refusal_says_why() {
        let world = world("ripping-eject").await;
        let fixture = Fixture::new("ripping-eject-disc", 0, &[30]);
        world.discs.insert("/dev/sr0", fixture.disc.clone());
        let (outbox, mut inbox) = mpsc::unbounded_channel();
        world.ripper.connected(outbox);
        loop {
            if let AgentMessage::Disc(DiscReport {
                drive,
                disc: Some(_),
                ..
            }) = next(&mut inbox).await
                && drive.device == "/dev/sr0"
            {
                break;
            }
        }
        assert_eq!(world.discs.held("/dev/sr0"), 0);
        assert_eq!(
            world.ripper.eject(DriveTarget::new("/dev/sr0")).await,
            Outcome::Succeeded
        );
        assert!(world.discs.ejected("/dev/sr0"));
        let AgentMessage::Disc(report) = next_not_progress(&mut inbox).await else {
            panic!("the disc coming out");
        };
        assert_eq!(
            (report.drive.device.as_str(), report.disc),
            ("/dev/sr0", None)
        );
        assert_eq!(report.tray, Some(Tray::Open));
        // Closing it again says so at once, then brings the disc back.
        assert_eq!(
            world.ripper.load(DriveTarget::new("/dev/sr0")).await,
            Outcome::Succeeded
        );
        let AgentMessage::Disc(report) = next_not_progress(&mut inbox).await else {
            panic!("the tray closing");
        };
        assert_eq!((report.disc, report.tray), (None, Some(Tray::Closed)));
        let AgentMessage::Disc(report) = next_not_progress(&mut inbox).await else {
            panic!("the disc going in");
        };
        assert!(report.disc.is_some());
        assert_eq!(report.tray, Some(Tray::Closed));

        // Something else holding the device: the driver's refusal is the answer.
        let held = world.discs.open("/dev/sr0").unwrap();
        let Outcome::Failed { message } = world.ripper.eject(DriveTarget::new("/dev/sr0")).await
        else {
            panic!("a held device doesn't eject");
        };
        assert!(message.contains("busy"), "{message}");
        drop(held);
    }

    #[tokio::test]
    async fn an_empty_drive_s_tray_is_reported_as_it_moves() {
        let world = world("ripping-tray").await;
        let (outbox, mut inbox) = mpsc::unbounded_channel();
        world.ripper.connected(outbox);
        // The next report for /dev/sr1, the empty Drive: its tray.
        async fn tray(inbox: &mut mpsc::UnboundedReceiver<AgentMessage>) -> Option<Tray> {
            loop {
                if let AgentMessage::Disc(report) = next_not_progress(inbox).await
                    && report.drive.device == "/dev/sr1"
                {
                    assert_eq!(report.disc, None);
                    return report.tray;
                }
            }
        }
        // Looked at: closed.
        while tray(&mut inbox).await != Some(Tray::Closed) {}
        // Opened by hand (the drive's button): reported at the next look.
        world.discs.eject("/dev/sr1").unwrap();
        assert_eq!(tray(&mut inbox).await, Some(Tray::Open));
        // Closed from the server: reported at once.
        assert_eq!(
            world.ripper.load(DriveTarget::new("/dev/sr1")).await,
            Outcome::Succeeded
        );
        assert_eq!(tray(&mut inbox).await, Some(Tray::Closed));
        // And opened from the server.
        assert_eq!(
            world.ripper.eject(DriveTarget::new("/dev/sr1")).await,
            Outcome::Succeeded
        );
        assert_eq!(tray(&mut inbox).await, Some(Tray::Open));
    }
}
