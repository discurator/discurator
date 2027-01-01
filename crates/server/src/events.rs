//! Live updates for browsers: the in-process event bus behind
//! `GET /api/events`.
//!
//! Anything in the server that changes what a browser shows publishes a
//! [`LiveEvent`] on the [`Bus`] in `AppState` (`state.events.publish(..)`).
//! Every connected stream gets it, as JSON in an SSE `data:` field, tagged
//! with its `type`. An event published with [`Bus::publish_to`] goes only to
//! one User's streams (and is skipped, id and all, on everyone else's).
//!
//! # Event ids and reconnecting
//!
//! Every event carries an SSE `id`, `<epoch>-<sequence>`: the epoch is
//! random per server process and the sequence counts the events it has
//! published. Clients treat the id as opaque and send the last one they saw
//! back as `Last-Event-ID` when they reconnect (`EventSource` does this by
//! itself). The bus keeps the last [`Bus::DEFAULT_CAPACITY`] events in
//! memory, so on reconnect:
//!
//! - an id from this process whose following events are all still kept gets
//!   an event with that id and no data, then exactly those events, replayed
//!   with their original ids, and then the live ones;
//! - any other id (unparseable, from before a restart, or so old that events
//!   after it have been dropped) gets one [`LiveEvent::Resync`], telling the
//!   client to refetch what it shows, and then the live ones.
//!
//! A connection without `Last-Event-ID` starts with an event that has an id
//! and no data. Clients don't see it as an event, but it sets their last
//! event id, so a client that drops before anything was published still
//! resumes from the right place. A resumed connection starts the same way,
//! so its client knows it is open even when it missed nothing.
//!
//! Connect the stream before fetching what to show, so nothing published in
//! between is lost, or resume it from [`Bus::position`] as it was before the
//! fetch: `GET /api/me` returns it as `event_id`, which is how the web app,
//! fetching its first page and connecting at once, misses nothing (#286).
//!
//! A client too slow to keep up (more than the capacity behind) also gets a
//! `Resync`, with the newest id, and nothing it had fallen behind on.
//!
//! # Who gets what
//!
//! An event about a Collection or what is in it (its Copies, Rips, Discogs
//! link, suggested Copies) goes only to the streams of Users who may see
//! that Collection (#83), as the bus's [`access::Directory`] says when it is
//! published. Whatever changes a Collection's sharing, or makes or deletes
//! one, or changes who is in a User group, reloads the directory before
//! publishing (a Collection's deletion after), and a change of who may see
//! a Collection goes to whoever could see it before or can now
//! ([`Bus::publish_shared`]). A Collection the directory doesn't know yet
//! gets its events to everyone, as all events went before. Everything else
//! (the catalogue, Locations, Agents, jobs) goes to everyone, and
//! [`Bus::publish_to`] to one User.
//!
//! The replay buffer is in memory only: after a restart every client
//! resyncs. That is deliberate. The events are hints to refetch or progress
//! to show, never the record of anything; the database is.

use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

use serde::Serialize;
use tokio::sync::{
    broadcast::{self, error::RecvError},
    watch,
};
use utoipa::ToSchema;

use crate::{
    access::{self, Sharing},
    event_streams::Streams,
    stopped::StoppedBy,
};

/// One live update, sent as the `data` of a server-sent event on
/// `GET /api/events`. `type` says which.
///
/// More types will be added (rip progress, Discogs sync status); clients
/// ignore types they don't know.
#[derive(Clone, Debug, PartialEq, Serialize, ToSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum LiveEvent {
    /// Events were missed (after a restart, or after falling too far
    /// behind): refetch whatever is shown, because some of it may be stale.
    Resync,
    /// An Administrator changed the server's settings (`GET /api/settings`).
    SettingsChanged,
    /// A test event, with no meaning. Debug builds publish one on
    /// `POST /api/events/dev-ping`, to the sender's own streams only.
    Ping {
        /// Whatever the sender put in it.
        message: String,
    },
    /// An Artist was created or changed.
    ArtistChanged {
        /// The Artist's id.
        artist_id: i64,
    },
    /// An Artist was deleted.
    ArtistDeleted {
        /// The Artist's id.
        artist_id: i64,
    },
    /// An Artist was merged into another (#398), and is gone. Sent before
    /// its `artist_deleted`, so a page showing it can say where it went.
    ArtistMerged {
        /// The merged Artist's id.
        artist_id: i64,
        /// The Artist it was merged into, which has its credits now.
        into_artist_id: i64,
    },
    /// The suggested merges changed (#400): a search started, moved on or
    /// ended, or a pair was dismissed or brought back.
    SuggestedMergesChanged {
        /// Where the latest search is, if one has run.
        state: Option<crate::suggested_merges::SuggestedMergeSearchState>,
        /// The Artists it has asked MusicBrainz about, of `to_ask`.
        asked: i64,
        to_ask: i64,
    },
    /// The Link search moved on (#697): it started, searched another
    /// Release, or stopped. The Suggested links may have changed with it.
    LinkSearchChanged {
        state: crate::suggested_links::search::LinkSearchState,
        /// The Releases it has searched, of `total`.
        searched: i64,
        total: i64,
    },
    /// The Fill-in pull moved on (#869): it started, went through another
    /// Release or Artist, or stopped. Those it filled are sent as changed
    /// too.
    FillInPullChanged {
        state: crate::fill_in::FillInState,
        /// The Releases and Artists it has gone through, of `total`.
        done: i64,
        total: i64,
    },
    /// Suggested links were linked or dismissed (#697).
    SuggestedLinksChanged {},
    /// A Release was created or changed, its Media and Tracks included.
    ReleaseChanged {
        /// The Release's id.
        release_id: i64,
    },
    /// A Release was deleted, with its Media and Tracks.
    ReleaseDeleted {
        /// The Release's id.
        release_id: i64,
    },
    /// A Release's images changed: one was added, changed, moved, reordered
    /// or deleted (`GET /api/releases/{id}/images`). When its front changed
    /// too, a `release_front_changed` follows.
    ReleaseImagesChanged {
        /// The Release's id.
        release_id: i64,
    },
    /// A Release's front image changed: a new one, another image made the
    /// front, or the front deleted or made another kind. Release and Copy
    /// summaries carry the front (`front_image`), so clients showing covers
    /// refetch those of this Release. Media libraries re-embed the front in
    /// the Release's Holdings on it.
    ReleaseFrontChanged {
        /// The Release's id.
        release_id: i64,
        /// The front image now, if the Release has one.
        image_id: Option<i64>,
    },
    /// A Collection was created, renamed, given to another owner, or linked
    /// to a Discogs account, unlinked, or its Discogs account's folders and
    /// fields were refreshed (`/api/collections/{id}/discogs`). Its
    /// `copy_count` and `digital_count` change with `copy_changed` and
    /// `copy_deleted`, which carry its id, and its `ripped_count` with
    /// those, `rip_changed` and a Release's `release_changed` too.
    CollectionChanged {
        /// The Collection's id.
        collection_id: i64,
    },
    /// A Collection was deleted.
    CollectionDeleted {
        /// The Collection's id.
        collection_id: i64,
    },
    /// A User was added or changed by an Administrator, or changed their own
    /// name or email address.
    UserChanged {
        /// The User's id.
        user_id: i64,
    },
    /// A User was deleted. The User groups they were in get a
    /// `user_group_changed` each, and the Collections they had a grant on a
    /// `collection_changed`.
    UserDeleted {
        /// The User's id.
        user_id: i64,
    },
    /// A User group was made or renamed, or someone was added to it or taken
    /// out. The Collections it has a grant on get a `collection_changed`
    /// each, for whoever could see them before or can now.
    UserGroupChanged {
        /// The User group's id.
        user_group_id: i64,
    },
    /// A User group was deleted, and its grants with it: the Collections it
    /// had one on get a `collection_changed` each.
    UserGroupDeleted {
        /// The User group's id.
        user_group_id: i64,
    },
    /// A Copy was added or changed, its Discs' conditions included, or
    /// moved to another Collection: a client showing the one it left sees a
    /// Copy it lists. A Copy also shows its Release's summary and Discs of
    /// its Media, which change with `release_changed` for its Release.
    CopyChanged {
        /// The Copy's id.
        copy_id: i64,
        /// The Collection it is in now.
        collection_id: i64,
        /// The Location it is in now, if any. A move out of a Location
        /// doesn't say which it left: a client showing a Location's Copies
        /// sees a Copy it lists.
        location_id: Option<i64>,
        /// The Release it is a copy of.
        release_id: i64,
    },
    /// A Copy was deleted, with its Discs.
    CopyDeleted {
        /// The Copy's id.
        copy_id: i64,
        /// The Collection it was in.
        collection_id: i64,
        /// The Location it was in, if any.
        location_id: Option<i64>,
        /// The Release it was a copy of.
        release_id: i64,
    },
    /// A Collection's import from its Discogs account started, made
    /// progress or stopped (`/api/collections/{id}/discogs/import`). Its
    /// suggested Copies may have changed too.
    DiscogsImportChanged {
        /// The Collection's id.
        collection_id: i64,
        /// Where the import is now.
        state: crate::discogs::import::ImportState,
        /// How many of the collection's items it has listed.
        items_listed: i64,
        /// How many items Discogs says the collection has, once it has
        /// said.
        items_total: Option<i64>,
        /// How many of the releases to fetch it has fetched.
        releases_fetched: i64,
        /// How many Discogs releases no Release is linked to it fetches.
        releases_total: i64,
    },
    /// A Collection's Discogs conflicts were found, changed or resolved
    /// (`/api/collections/{id}/discogs/conflicts`).
    DiscogsConflictsChanged {
        /// The Collection's id.
        collection_id: i64,
    },
    /// A Collection's suggested Copies were accepted, dismissed or changed
    /// (`/api/collections/{id}/suggested-copies`).
    SuggestedCopiesChanged {
        /// The Collection's id.
        collection_id: i64,
    },
    /// Accepting a Collection's suggested Copies started, accepted a batch
    /// or stopped (`/api/collections/{id}/suggested-copies/accept`). Its
    /// results may have changed too.
    SuggestedCopiesAcceptChanged {
        /// The Collection's id.
        collection_id: i64,
        /// Where the run is now.
        state: crate::suggested_copies::AcceptState,
        /// How many suggestions it takes.
        total: i64,
        /// How many of them it has accepted.
        accepted: i64,
        /// How many of them it has skipped.
        skipped: i64,
    },
    /// A push to Discogs (`/api/collections/{id}/discogs/pushes`) was asked
    /// for, started, finished or failed: a Copy's push status
    /// (`discogs_pushes` on the Copy) changed with it.
    DiscogsPushChanged {
        /// The push's id.
        push_id: i64,
        /// The Collection whose Discogs account it pushes to.
        collection_id: i64,
        /// The Copy it pushes, while there is one.
        copy_id: Option<i64>,
        /// Its state now.
        state: crate::discogs::push::PushState,
    },
    /// An Agent reported a Rip of a Disc, now stored: the Disc's rip state,
    /// and its Copy's, may have changed, so a client showing the Copy
    /// refetches it.
    RipRecorded {
        /// The Rip's id.
        rip_id: i64,
        /// The Disc ripped.
        disc_id: i64,
        /// The Copy the Disc is in.
        copy_id: i64,
        /// The Collection the Copy is in.
        collection_id: i64,
        /// The Release the Copy is a copy of.
        release_id: i64,
        /// The Rip's Verdict.
        verdict: discurator_protocol::Verdict,
    },
    /// A Rip was deleted: the Disc's rip state, and its Copy's, may have
    /// changed.
    RipDeleted {
        /// The Rip's id.
        rip_id: i64,
        /// The Disc it was of.
        disc_id: i64,
        /// The Copy the Disc is in.
        copy_id: i64,
        /// The Collection the Copy is in.
        collection_id: i64,
        /// The Release the Copy is a copy of.
        release_id: i64,
    },
    /// A Rip's staged files changed: it was staged, a job to finish or
    /// discard it was planned, or that job ended. Its `staged` says where
    /// it is.
    RipChanged {
        /// The Rip's id.
        rip_id: i64,
        /// The Disc it is of.
        disc_id: i64,
        /// The Copy the Disc is in.
        copy_id: i64,
        /// The Collection the Copy is in.
        collection_id: i64,
        /// The Release the Copy is a copy of.
        release_id: i64,
    },
    /// The Release's Holdings in the Media library changed: one was made,
    /// files went into one or out of it, one was marked as having a newer
    /// Rip elsewhere, or one was forgotten.
    HoldingsChanged {
        /// The Release.
        release_id: i64,
        /// The library.
        media_library_id: i64,
    },
    /// A bulk job of a Media library changed: its surveys came back, it was
    /// executed or cancelled, or one of its Holdings' jobs ended
    /// (`GET /api/bulk-jobs/{id}`).
    BulkJobChanged {
        bulk_job_id: i64,
        media_library_id: i64,
    },
    /// A Transfer changed: a job of it ended, it switched, finished, failed
    /// or was cancelled (`GET /api/transfers/{id}`).
    TransferChanged {
        transfer_id: i64,
        source_media_library_id: Option<i64>,
        target_media_library_id: i64,
    },
    /// A Scan of a Media library changed: it was started, its Agent sent
    /// more of the files it found (`files`), or it ended.
    ScanChanged {
        /// The Scan.
        scan_id: i64,
        /// Its library.
        media_library_id: i64,
        /// How many files its Agent has sent so far.
        files: i64,
    },
    /// A scheduled Scan of a Media library (#504) ended having found
    /// albums, new or found with other files, waiting in its Scan review.
    /// For Administrators only, whose notifications it is.
    ScheduledScanFoundAlbums {
        /// The Scan.
        scan_id: i64,
        /// Its library.
        media_library_id: i64,
        /// The Found albums it found new, or found with other files.
        found_albums: i64,
    },
    /// A scheduled verify of a Media library (#504) ended having found
    /// Holdings whose files' audio changed or went missing, or with jobs
    /// that failed. Of a Mirror, only what couldn't be repaired counts, so it
    /// comes once the repairs have ended. For Administrators only, whose
    /// notifications it is.
    ScheduledVerifyFoundProblems {
        /// The verify's bulk job.
        bulk_job_id: i64,
        /// Its library.
        media_library_id: i64,
        /// The Holdings whose files' audio isn't what it was.
        damaged: i64,
        /// The Holdings with files missing.
        missing: i64,
        /// Of a Mirror, the files that weren't as they should be and couldn't
        /// be copied again from its source; 0 for other libraries.
        unrepaired: i64,
        /// Its jobs that failed or were cancelled.
        failed: i64,
    },
    /// Something about a library that follows another needs an Administrator
    /// (#1172), from now on: it is in the library's `follows.problems` until it
    /// is solved. For Administrators only, whose notifications it is.
    FollowingProblem {
        /// The library.
        media_library_id: i64,
        /// What it is.
        kind: crate::following::problems::ProblemKind,
    },
    /// A Found album changed: a Scan found it (or found it again with
    /// other files), matching suggested a Release for it, or an Administrator
    /// confirmed, ignored or un-ignored it, or chose for it.
    FoundAlbumChanged {
        /// The Found album.
        found_album_id: i64,
        /// Its library.
        media_library_id: i64,
    },
    /// A Location was created, renamed, its notes changed, or moved to
    /// another parent. A move changes the `path` of every Location under it
    /// too, with only this one event, for the Location that moved: clients
    /// refetch the tree (`GET /api/locations`), which is one call. Its Copy
    /// counts change with `copy_changed` and `copy_deleted`.
    LocationChanged {
        /// The Location's id.
        location_id: i64,
    },
    /// A Location was deleted. It had no sub-Locations or Copies.
    LocationDeleted {
        /// The Location's id.
        location_id: i64,
    },
    /// An Agent connected to the server, or reconnected. It is `online`
    /// until an `agent_offline` for it. The version from its hello
    /// (`agent_version`) is kept by then.
    AgentOnline {
        /// The Agent's id.
        agent_id: i64,
    },
    /// An Agent's connection to the server ended, or went silent. Its
    /// `last_seen_at` says when.
    AgentOffline {
        /// The Agent's id.
        agent_id: i64,
    },
    /// An Agent was registered, changed (its name, capabilities, `enabled`
    /// or token) or deleted, or reported other roots it allows Media
    /// libraries under (`allowed_library_roots`).
    AgentChanged {
        /// The Agent's id.
        agent_id: i64,
    },
    /// A Media library was created or changed, or its Agent started or
    /// stopped allowing its root (`root_allowed`).
    MediaLibraryChanged {
        /// The Media library's id.
        media_library_id: i64,
        /// The Agent it is on.
        agent_id: i64,
    },
    /// The dry run of a library that is to follow another got further, or
    /// changed state (`GET /api/media-libraries/{id}/follow-dry-run`).
    /// Administrators only.
    FollowDryRunChanged {
        /// The library that is to follow.
        media_library_id: i64,
    },
    /// A Media library was deleted. The Collections it was the default of
    /// get a `collection_changed` each.
    MediaLibraryDeleted {
        /// The Media library's id.
        media_library_id: i64,
        /// The Agent it was on.
        agent_id: i64,
    },
    /// A Rip session started (a disc went into a Drive), changed state, got
    /// further (at most about once a second while ripping), or its disc came
    /// out: refetch it (`GET /api/rip-sessions/{id}`).
    RipSessionChanged {
        /// The session's id.
        session_id: i64,
        /// Its Drive.
        drive_id: i64,
    },
    /// A Drive was reported for the first time, reported again, went absent
    /// from its Agent's report, or was changed by someone.
    DriveChanged {
        /// The Drive's id.
        drive_id: i64,
        /// The Agent it is on.
        agent_id: i64,
    },
    /// A job was planned, queued, handed to its Agent, got an operation
    /// further, was asked to stop, or finished: refetch it for its results
    /// and log. A list can update its row from this alone.
    JobChanged {
        /// The job's id.
        job_id: i64,
        /// What it is for: with `agent_id` and `media_library_id`, enough
        /// for a filtered list to tell whether a job it hasn't seen belongs
        /// in it.
        kind: crate::jobs::JobKind,
        /// The Agent that carries it out.
        agent_id: i64,
        /// The library it works in; `null` once the library is deleted.
        media_library_id: Option<i64>,
        /// Where it is now.
        state: crate::jobs::JobState,
        /// How many of its operations are done.
        done: u32,
        /// How many operations it has.
        total: u32,
        /// It has been asked to stop, and stops after the operation it is
        /// in.
        cancel_requested: bool,
        /// Who stopped it, or asked it to stop: as on the job.
        stopped_by: Option<StoppedBy>,
        /// An operation found that writing tags or a cover would have
        /// changed a file's audio (the file was kept as it was).
        corrupted: bool,
    },
}

impl LiveEvent {
    /// Whether only Administrators' streams get it: what only they are told.
    pub fn admins_only(&self) -> bool {
        matches!(
            self,
            Self::ScheduledScanFoundAlbums { .. }
                | Self::ScheduledVerifyFoundProblems { .. }
                | Self::FollowingProblem { .. }
                | Self::FollowDryRunChanged { .. }
        )
    }

    /// The Collection the event is about, or that what it is about is in:
    /// only those who may see it get the event.
    pub fn collection_id(&self) -> Option<i64> {
        match self {
            Self::CollectionChanged { collection_id, .. }
            | Self::CollectionDeleted { collection_id, .. }
            | Self::CopyChanged { collection_id, .. }
            | Self::CopyDeleted { collection_id, .. }
            | Self::DiscogsImportChanged { collection_id, .. }
            | Self::DiscogsConflictsChanged { collection_id, .. }
            | Self::SuggestedCopiesChanged { collection_id, .. }
            | Self::SuggestedCopiesAcceptChanged { collection_id, .. }
            | Self::DiscogsPushChanged { collection_id, .. }
            | Self::RipRecorded { collection_id, .. }
            | Self::RipDeleted { collection_id, .. }
            | Self::RipChanged { collection_id, .. } => Some(*collection_id),
            _ => None,
        }
    }
}

/// The in-process event bus. Cheap to clone: every clone is the same bus.
#[derive(Clone)]
pub struct Bus {
    inner: Arc<Inner>,
}

struct Inner {
    /// Who may see each Collection, for the events about them.
    sharing: access::Directory,
    /// Random per process, so ids from before a restart are recognised as
    /// unknown rather than mistaken for this process's.
    epoch: u64,
    capacity: usize,
    state: Mutex<State>,
    /// The open streams, to end when whose they are may no longer have them.
    streams: Streams,
    /// Becomes true on shutdown, which ends every stream.
    closed: watch::Sender<bool>,
}

struct State {
    /// The sequence number of the latest event; 0 before the first.
    head: u64,
    /// The latest `capacity` events, oldest first.
    recent: VecDeque<Published>,
    /// Sent to under the lock, so a new subscriber's replay and its live
    /// events neither overlap nor leave a gap.
    sender: broadcast::Sender<Published>,
}

#[derive(Clone)]
struct Published {
    sequence: u64,
    /// The event as JSON, serialised once for every subscriber.
    data: Arc<str>,
    audience: Audience,
}

/// Whose streams get an event.
#[derive(Clone)]
enum Audience {
    Everyone,
    /// Administrators'.
    Admins,
    /// One User's.
    User(i64),
    /// Those of Users who may see the Collection as one of these says: as
    /// it is shared now, and for a change of sharing, as it was before.
    Collection(Arc<[Arc<Sharing>]>),
}

/// The User a stream is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Viewer {
    pub user_id: i64,
    pub is_admin: bool,
}

impl Published {
    fn is_for(&self, viewer: Viewer) -> bool {
        match &self.audience {
            Audience::Everyone => true,
            Audience::Admins => viewer.is_admin,
            Audience::User(id) => *id == viewer.user_id,
            Audience::Collection(sharings) => sharings.iter().any(|sharing| {
                access::permits(
                    sharing.access(viewer.user_id, viewer.is_admin),
                    access::Action::View,
                )
            }),
        }
    }
}

/// What a stream sends next: an SSE event's `id` and `data`. `data` is
/// `None` only for the id-only event that starts a fresh connection.
#[derive(Clone, Debug, PartialEq)]
pub struct Delivery {
    pub id: String,
    pub data: Option<Arc<str>>,
}

impl Default for Bus {
    fn default() -> Self {
        Self::new(Self::DEFAULT_CAPACITY)
    }
}

impl Bus {
    /// How many events are kept for reconnecting clients.
    pub const DEFAULT_CAPACITY: usize = 1024;

    /// A bus that keeps the last `capacity` events for replay.
    pub fn new(capacity: usize) -> Self {
        Self::with_streams(capacity, Streams::default())
    }

    /// [`new`](Self::new), with `streams` to keep the open ones in.
    pub fn with_streams(capacity: usize, streams: Streams) -> Self {
        assert!(capacity > 0, "the replay buffer needs room for an event");
        let mut epoch = [0; 8];
        getrandom::fill(&mut epoch).expect("the operating system's random number generator failed");
        let (sender, _) = broadcast::channel(capacity);
        Self {
            inner: Arc::new(Inner {
                sharing: access::Directory::default(),
                epoch: u64::from_le_bytes(epoch),
                capacity,
                state: Mutex::new(State {
                    head: 0,
                    recent: VecDeque::with_capacity(capacity),
                    sender,
                }),
                streams,
                closed: watch::Sender::new(false),
            }),
        }
    }

    /// Who may see each Collection, which decides who gets the events about
    /// them: reload it after changing that, before publishing.
    pub fn sharing(&self) -> &access::Directory {
        &self.inner.sharing
    }

    /// The open streams.
    pub fn streams(&self) -> &Streams {
        &self.inner.streams
    }

    /// Send `event` to every connected client that may see what it is
    /// about (see the module docs), and keep it for reconnecting ones.
    /// Returns its id.
    pub fn publish(&self, event: LiveEvent) -> String {
        let audience = match event
            .collection_id()
            .and_then(|id| self.inner.sharing.get(id))
        {
            Some(sharing) => Audience::Collection(Arc::from([sharing])),
            None if event.admins_only() => Audience::Admins,
            None => Audience::Everyone,
        };
        self.publish_for(audience, event)
    }

    /// Like [`publish`](Self::publish), for an event about a change to who
    /// may see a Collection: also to the Users who could see it as
    /// `before` says, so a page they still have open learns it has gone.
    pub fn publish_shared(&self, before: Option<Arc<Sharing>>, event: LiveEvent) -> String {
        let now = event
            .collection_id()
            .and_then(|id| self.inner.sharing.get(id));
        let sharings: Vec<Arc<Sharing>> = before.into_iter().chain(now).collect();
        let audience = if sharings.is_empty() {
            Audience::Everyone
        } else {
            Audience::Collection(sharings.into())
        };
        self.publish_for(audience, event)
    }

    /// Like [`publish`](Self::publish), but only the streams of the User
    /// `user_id` get `event`, live or replayed.
    pub fn publish_to(&self, user_id: i64, event: LiveEvent) -> String {
        self.publish_for(Audience::User(user_id), event)
    }

    fn publish_for(&self, audience: Audience, event: LiveEvent) -> String {
        let data: Arc<str> = serde_json::to_string(&event)
            .expect("a LiveEvent always serialises")
            .into();
        let mut state = self.inner.lock();
        state.head += 1;
        let published = Published {
            sequence: state.head,
            data,
            audience,
        };
        if state.recent.len() == self.inner.capacity {
            state.recent.pop_front();
        }
        state.recent.push_back(published.clone());
        // An error only means nobody is connected.
        let _ = state.sender.send(published);
        self.inner.id(state.head)
    }

    /// The id of the latest event: a stream resumed from it gets everything
    /// published from now on. `GET /api/me` hands it out, so that a client
    /// can fetch what it shows before connecting and still miss nothing.
    pub fn position(&self) -> String {
        let state = self.inner.lock();
        self.inner.id(state.head)
    }

    /// Start a stream for the User `user_id`, who isn't an Administrator, on a
    /// client that last saw `last_event_id`, or none for a fresh connection.
    /// See the module docs for what it gets first.
    pub fn subscribe(&self, user_id: i64, last_event_id: Option<&str>) -> Subscription {
        self.subscribe_as(
            Viewer {
                user_id,
                is_admin: false,
            },
            last_event_id,
        )
    }

    /// [`subscribe`](Self::subscribe) for `viewer`, Administrator or not.
    pub fn subscribe_as(&self, viewer: Viewer, last_event_id: Option<&str>) -> Subscription {
        let state = self.inner.lock();
        let receiver = state.sender.subscribe();
        let head = state.head;
        let pending = match last_event_id {
            None => VecDeque::from([Delivery {
                id: self.inner.id(head),
                data: None,
            }]),
            Some(id) => match self.inner.resumable(&state, id) {
                // The id it resumes from first, so a client that missed
                // nothing still hears the stream is open.
                Some(seen) => std::iter::once(Delivery {
                    id: self.inner.id(seen),
                    data: None,
                })
                .chain(
                    state
                        .recent
                        .iter()
                        .filter(|event| event.sequence > seen && event.is_for(viewer))
                        .map(|event| self.inner.delivery(event)),
                )
                .collect(),
                None => VecDeque::from([self.inner.resync(head)]),
            },
        };
        drop(state);
        Subscription {
            inner: self.inner.clone(),
            viewer,
            pending,
            receiver,
            closed: self.inner.closed.subscribe(),
        }
    }

    /// End every stream, now and from now on: on shutdown, so open
    /// connections don't hold the server up. A stream still sends the
    /// events published before this, then ends.
    pub fn close(&self) {
        self.inner.closed.send_replace(true);
    }
}

impl Inner {
    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        // Nothing panics while holding the lock, but a poisoned buffer would
        // still be consistent.
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn id(&self, sequence: u64) -> String {
        format!("{:016x}-{sequence}", self.epoch)
    }

    /// The sequence `id` stands for, if it is this process's and every event
    /// after it is still kept.
    fn resumable(&self, state: &State, id: &str) -> Option<u64> {
        let (epoch, sequence) = id.split_once('-')?;
        let epoch = u64::from_str_radix(epoch, 16).ok()?;
        let sequence: u64 = sequence.parse().ok()?;
        let oldest_kept = state.head - state.recent.len() as u64 + 1;
        (epoch == self.epoch && sequence <= state.head && sequence + 1 >= oldest_kept)
            .then_some(sequence)
    }

    fn delivery(&self, event: &Published) -> Delivery {
        Delivery {
            id: self.id(event.sequence),
            data: Some(event.data.clone()),
        }
    }

    fn resync(&self, head: u64) -> Delivery {
        Delivery {
            id: self.id(head),
            data: Some(
                serde_json::to_string(&LiveEvent::Resync)
                    .expect("a LiveEvent always serialises")
                    .into(),
            ),
        }
    }
}

/// One client's stream of events, from [`Bus::subscribe`].
pub struct Subscription {
    inner: Arc<Inner>,
    /// Whose stream this is: events for other Users, or about Collections
    /// they may not see, are skipped.
    viewer: Viewer,
    /// What to send before the live events: the replay, a resync, or the
    /// starting id.
    pending: VecDeque<Delivery>,
    /// The live events, from just after the replay or resync.
    receiver: broadcast::Receiver<Published>,
    closed: watch::Receiver<bool>,
}

impl Subscription {
    /// The next thing to send, or `None` once the bus is closed.
    pub async fn next(&mut self) -> Option<Delivery> {
        if *self.closed.borrow() {
            return self.published_before_closing();
        }
        if let Some(delivery) = self.pending.pop_front() {
            return Some(delivery);
        }
        loop {
            let received = tokio::select! {
                biased;
                _ = self.closed.wait_for(|closed| *closed) => None,
                received = self.receiver.recv() => Some(received),
            };
            let Some(received) = received else {
                return self.published_before_closing();
            };
            return match received {
                Ok(event) if !event.is_for(self.viewer) => continue,
                Ok(event) => Some(self.inner.delivery(&event)),
                Err(RecvError::Lagged(_)) => {
                    // Start again from the newest event: whatever is still
                    // queued is older than the resync, which tells the client
                    // to refetch it anyway.
                    let state = self.inner.lock();
                    self.receiver = state.sender.subscribe();
                    Some(self.inner.resync(state.head))
                }
                Err(RecvError::Closed) => None,
            };
        }
    }

    /// Once the bus is closed: the live events published before it closed
    /// that this stream hasn't sent yet, such as the Agents going offline
    /// on shutdown, and then the end.
    fn published_before_closing(&mut self) -> Option<Delivery> {
        loop {
            let event = self.receiver.try_recv().ok()?;
            if event.is_for(self.viewer) {
                return Some(self.inner.delivery(&event));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The User the tests' streams are for.
    const USER: i64 = 1;

    fn ping(message: &str) -> LiveEvent {
        LiveEvent::Ping {
            message: message.to_owned(),
        }
    }

    fn data(delivery: &Delivery) -> serde_json::Value {
        serde_json::from_str(delivery.data.as_deref().unwrap()).unwrap()
    }

    #[test]
    fn events_serialise_with_their_type() {
        assert_eq!(
            serde_json::to_value(LiveEvent::Resync).unwrap(),
            serde_json::json!({"type": "resync"})
        );
        assert_eq!(
            serde_json::to_value(ping("hi")).unwrap(),
            serde_json::json!({"type": "ping", "message": "hi"})
        );
    }

    #[tokio::test]
    async fn a_fresh_subscription_starts_with_the_current_id() {
        let bus = Bus::new(4);
        let id = bus.publish(ping("before"));
        let mut subscription = bus.subscribe(USER, None);
        let first = subscription.next().await.unwrap();
        assert_eq!(first, Delivery { id, data: None });
        let id = bus.publish(ping("after"));
        let next = subscription.next().await.unwrap();
        assert_eq!(next.id, id);
        assert_eq!(data(&next)["message"], "after");
    }

    #[tokio::test]
    async fn resuming_starts_with_the_id_it_resumes_from() {
        let bus = Bus::new(4);
        let seen = bus.publish(ping("1"));
        // Nothing was missed, and still the client hears the stream is open.
        let mut subscription = bus.subscribe(USER, Some(&seen));
        let first = subscription.next().await.unwrap();
        assert_eq!(
            first,
            Delivery {
                id: seen,
                data: None
            }
        );
    }

    #[tokio::test]
    async fn the_position_is_where_a_client_resumes_without_missing_anything() {
        let bus = Bus::new(4);
        let empty = bus.position();
        bus.publish(ping("1"));
        let position = bus.position();
        let missed = bus.publish(ping("2"));

        let mut subscription = bus.subscribe(USER, Some(&position));
        assert_eq!(subscription.next().await.unwrap().id, position);
        let next = subscription.next().await.unwrap();
        assert_eq!(next.id, missed);
        assert_eq!(data(&next)["message"], "2");

        // Before the first event too.
        let mut subscription = bus.subscribe(USER, Some(&empty));
        assert_eq!(subscription.next().await.unwrap().id, empty);
        assert_eq!(data(&subscription.next().await.unwrap())["message"], "1");
    }

    #[tokio::test]
    async fn resuming_replays_only_what_was_missed() {
        let bus = Bus::new(4);
        let seen = bus.publish(ping("1"));
        bus.publish(ping("2"));
        bus.publish(ping("3"));
        let mut subscription = bus.subscribe(USER, Some(&seen));
        assert!(subscription.next().await.unwrap().data.is_none());
        assert_eq!(data(&subscription.next().await.unwrap())["message"], "2");
        assert_eq!(data(&subscription.next().await.unwrap())["message"], "3");
        bus.publish(ping("4"));
        assert_eq!(data(&subscription.next().await.unwrap())["message"], "4");
    }

    #[tokio::test]
    async fn resuming_from_the_latest_id_replays_nothing() {
        let bus = Bus::new(4);
        let seen = bus.publish(ping("1"));
        let mut subscription = bus.subscribe(USER, Some(&seen));
        bus.publish(ping("2"));
        assert!(subscription.next().await.unwrap().data.is_none());
        assert_eq!(data(&subscription.next().await.unwrap())["message"], "2");
    }

    #[tokio::test]
    async fn the_oldest_kept_event_can_still_be_resumed_after() {
        let bus = Bus::new(2);
        let seen = bus.publish(ping("1"));
        bus.publish(ping("2"));
        bus.publish(ping("3"));
        // 1 has been dropped, but everything after it is kept.
        let mut subscription = bus.subscribe(USER, Some(&seen));
        assert!(subscription.next().await.unwrap().data.is_none());
        assert_eq!(data(&subscription.next().await.unwrap())["message"], "2");
        bus.publish(ping("4"));
        let mut too_old = bus.subscribe(USER, Some(&seen));
        assert_eq!(data(&too_old.next().await.unwrap())["type"], "resync");
    }

    #[tokio::test]
    async fn unknown_ids_resync_at_the_current_id() {
        let bus = Bus::new(4);
        let head = bus.publish(ping("1"));
        let other_process = Bus::new(4).publish(ping("elsewhere"));
        let ahead = format!("{}-99", head.split_once('-').unwrap().0);
        for id in ["", "nonsense", "zz-1", &other_process, &ahead] {
            let mut subscription = bus.subscribe(USER, Some(id));
            let first = subscription.next().await.unwrap();
            assert_eq!(first.id, head, "{id:?}");
            assert_eq!(data(&first)["type"], "resync", "{id:?}");
        }
    }

    #[tokio::test]
    async fn a_lagging_subscriber_resyncs_and_skips_what_it_missed() {
        let bus = Bus::new(2);
        let mut subscription = bus.subscribe(USER, None);
        subscription.next().await.unwrap();
        for n in 1..=5 {
            bus.publish(ping(&n.to_string()));
        }
        let resync = subscription.next().await.unwrap();
        assert_eq!(data(&resync)["type"], "resync");
        let id = bus.publish(ping("6"));
        let next = subscription.next().await.unwrap();
        assert_eq!(next.id, id);
        assert_eq!(data(&next)["message"], "6");
    }

    #[tokio::test]
    async fn closing_ends_every_subscription() {
        let bus = Bus::new(2);
        let mut subscription = bus.subscribe(USER, None);
        subscription.next().await.unwrap();
        let waiting = tokio::spawn(async move { subscription.next().await });
        bus.close();
        assert_eq!(waiting.await.unwrap(), None);
        assert_eq!(bus.subscribe(USER, None).next().await, None);
    }

    #[tokio::test]
    async fn what_was_published_before_closing_is_still_sent() {
        let bus = Bus::new(4);
        let mut subscription = bus.subscribe(USER, None);
        subscription.next().await.unwrap();
        let id = bus.publish(ping("last words"));
        bus.close();
        let last = subscription.next().await.unwrap();
        assert_eq!(last.id, id);
        assert_eq!(data(&last)["message"], "last words");
        assert_eq!(subscription.next().await, None);
        assert_eq!(bus.subscribe(USER, None).next().await, None);
    }

    #[tokio::test]
    async fn an_event_for_one_user_reaches_only_their_streams() {
        let bus = Bus::new(4);
        let seen = bus.publish(ping("before"));
        let mut theirs = bus.subscribe(USER, None);
        let mut others = bus.subscribe(USER + 1, None);
        theirs.next().await.unwrap();
        others.next().await.unwrap();

        let private = bus.publish_to(USER, ping("only theirs"));
        let public = bus.publish(ping("everyone's"));
        let next = theirs.next().await.unwrap();
        assert_eq!(next.id, private);
        assert_eq!(data(&next)["message"], "only theirs");
        assert_eq!(theirs.next().await.unwrap().id, public);
        // The other User's stream skips it, id and all.
        assert_eq!(others.next().await.unwrap().id, public);

        // Replayed the same way.
        let mut resumed = bus.subscribe(USER + 1, Some(&seen));
        assert_eq!(resumed.next().await.unwrap().id, seen);
        assert_eq!(resumed.next().await.unwrap().id, public);
        let mut resumed = bus.subscribe(USER, Some(&seen));
        assert_eq!(resumed.next().await.unwrap().id, seen);
        assert_eq!(resumed.next().await.unwrap().id, private);

        // And once the bus is closed.
        let last = bus.publish_to(USER, ping("last, theirs"));
        bus.close();
        assert_eq!(others.next().await, None);
        assert_eq!(theirs.next().await.unwrap().id, last);
        assert_eq!(theirs.next().await, None);
    }
}
