// Which cached queries each live event makes stale. This is the one place
// that maps the server's `LiveEvent`s to TanStack Query caches: when the
// server gains an event type (and the client is regenerated), the build fails
// here until the type has an entry. When a screen starts showing data that an
// event changes, add its query to that event's entry.

import type { QueryClient, QueryKey } from "@tanstack/react-query";

import type { HistoryObject, LiveEvent } from "@/client";
import type * as queries from "@/client/@tanstack/react-query.gen";
import { rememberMerge } from "@/lib/merged-artists";
import { forgetJobs, jobChanged } from "@/live/jobs";

/** An operation's id, as the generated `…QueryKey()` helpers use it: `getCopy`. */
export type QueryId = {
  [K in keyof typeof queries]: K extends `${string}InfiniteQueryKey`
    ? never
    : K extends `${infer Id}QueryKey`
      ? Id
      : never;
}[keyof typeof queries];

/**
 * Every cached query of one operation, or only those for one `{id}` in its
 * path. A partial query key: TanStack Query matches it against the generated
 * keys (`[{ _id, baseUrl, path, query }]`) whatever their other fields, so
 * `on("listCopies")` covers every page, filter and infinite list of Copies.
 */
export function on(id: QueryId, pathId?: number | null): QueryKey {
  return pathId == null ? [{ _id: id }] : [{ _id: id, path: { id: pathId } }];
}

/** What an event invalidates: some queries, or "all" of them. */
export type Invalidation = QueryKey[] | "all";

/**
 * An entry may also patch the cache itself (`cache`), for events too
 * frequent to refetch on: job progress.
 */
type Table = {
  [T in LiveEvent["type"]]: (
    event: Extract<LiveEvent, { type: T }>,
    cache: QueryClient,
  ) => Invalidation;
};

export const invalidations: Table = {
  // The server lost track of what this client has missed (after a restart,
  // or too far behind): everything may be stale.
  resync: () => {
    forgetJobs();
    return "all";
  },
  // A test event (`POST /api/events/dev-ping`); `useLiveEvent` shows it.
  ping: () => [],
  // An Administrator changed the server's settings (Settings › MCP).
  settings_changed: () => [on("getSettings")],

  // Artist names show in Release and Copy listings too.
  artist_changed: (e) => artist(e.artist_id),
  artist_deleted: (e) => artist(e.artist_id),
  // Before its `artist_deleted`: a page showing it then says where it went.
  artist_merged: (e) => {
    rememberMerge(e.artist_id, e.into_artist_id);
    return [...artist(e.artist_id), ...artist(e.into_artist_id)];
  },

  // A search's progress, or a pair dismissed or merged (#400).
  suggested_merges_changed: () => [on("listSuggestedMerges")],

  // A Link search moved on, or Suggested links were linked or dismissed
  // (#697).
  link_search_changed: () => [on("getLinkSearch"), on("listSuggestedLinks")],
  suggested_links_changed: () => [on("listSuggestedLinks")],
  // The Fill-in pull moved on (#869); what it filled comes as their own
  // changes.
  fill_in_pull_changed: () => [on("getFillInPull")],

  release_changed: (e) => release(e.release_id),
  release_deleted: (e) => release(e.release_id),

  // The Release's images, and what its sources have (which say what is
  // imported already).
  release_images_changed: (e) => [
    on("listImages", e.release_id),
    on("listSourceImages", e.release_id),
  ],
  // Release and Copy summaries carry the front image. A Copy doesn't say
  // which Release it is of in its key, so every Copy goes stale.
  release_front_changed: (e) => [
    on("listReleases"),
    on("getRelease", e.release_id),
    on("listReleaseCopies", e.release_id),
    on("listCopies"),
    on("getCopy"),
  ],

  collection_changed: (e) => collection(e.collection_id),
  collection_deleted: (e) => collection(e.collection_id),
  user_changed: (e) => users(e.user_id),
  user_deleted: (e) => users(e.user_id),
  // What it gives access to comes as each Collection's own change (#1334).
  user_group_changed: (e) => [on("listUserGroups"), on("getUserGroup", e.user_group_id)],
  user_group_deleted: (e) => [on("listUserGroups"), on("getUserGroup", e.user_group_id)],

  // An import's progress, and the suggested Copies it keeps.
  discogs_import_changed: (e) => suggestions(e.collection_id),
  suggested_copies_changed: (e) => suggestions(e.collection_id),
  // A pull or push found conflicts, or a User resolved them.
  discogs_conflicts_changed: (e) => [
    on("listDiscogsConflicts", e.collection_id),
    on("getDiscogsImport", e.collection_id),
  ],
  // Accepting them in the background: the run, and what it did with each.
  suggested_copies_accept_changed: (e) => [
    on("getSuggestedCopiesAccept", e.collection_id),
    on("listSuggestedCopiesAcceptResults", e.collection_id),
  ],

  // A Copy counts towards its Collection and its Location, and lists under
  // its Release. A move doesn't say which Location it left, so every
  // Location listing goes stale.
  copy_changed: (e) => copy(e),
  copy_deleted: (e) => copy(e),
  // A push to Discogs started, finished or failed: its Copy's push status,
  // which Copy lists carry, and the Collection's list of pushes.
  discogs_push_changed: (e) => [
    on("listDiscogsPushes", e.collection_id),
    ...(e.copy_id == null
      ? []
      : [on("getCopy", e.copy_id), on("listCopies"), on("listReleaseCopies")]),
  ],

  // A Rip changes its Disc's rip state and its Copy's, which Copy lists
  // show and filter by, and Browse's summary counts.
  rip_recorded: (e) => rip(e),
  rip_deleted: (e) => rip(e),
  // Its staged files: being finished or discarded, or gone into a Holding.
  rip_changed: (e) => [on("listCopyRips", e.copy_id), on("getRip", e.rip_id)],

  // Files went into a Holding or out of it. A Holding's key doesn't say its
  // Release, so every Holding goes stale, and so does every library's count
  // of them. Copies name the libraries holding their Release, and both
  // lists filter by it; a Copy's key doesn't say its Release either.
  holdings_changed: (e) => [
    on("listReleaseHoldings", e.release_id),
    on("getHolding"),
    on("listMediaLibraries"),
    on("getMediaLibrary"),
    on("listMediaLibraryHoldings", e.media_library_id),
    on("mediaLibraryHoldingSummary", e.media_library_id),
    on("listMediaLibraryHoldingIds", e.media_library_id),
    // One the library lost is one its Mirrors would remove.
    on("listMediaLibraryRemovals"),
    // And one its Mirrors can restore, or no longer have to (#1202).
    ...restorable,
    on("listCopies"),
    on("getCopy"),
    on("listReleaseCopies", e.release_id),
    on("listReleases"),
  ],

  location_changed: (e) => location(e.location_id),
  location_deleted: (e) => location(e.location_id),

  agent_online: (e) => [on("listAgents"), on("getAgent", e.agent_id)],
  agent_offline: (e) => [on("listAgents"), on("getAgent", e.agent_id)],
  // Registered, changed, deleted, or it reported other library roots,
  // which its libraries' `root_allowed` follows.
  agent_changed: (e) => [
    on("listAgents"),
    on("getAgent", e.agent_id),
    on("listAgentDrives", e.agent_id),
  ],

  // A Scan's progress, and the Found albums it finds and matching
  // suggests for (#59; the review is #79).
  // A library names its last Scan (#502).
  scan_changed: (e) => [
    on("getScan", e.scan_id),
    on("listMediaLibraryScans", e.media_library_id),
    on("listMediaLibraries"),
    on("getMediaLibrary", e.media_library_id),
  ],
  transfer_changed: (e) => [
    on("getTransfer", e.transfer_id),
    on("listTransfers"),
    // A restore's (#1202).
    ...restorable,
    on("listMediaLibraryHoldings", e.target_media_library_id),
    ...(e.source_media_library_id == null ? [] : [on("listMediaLibraryHoldings", e.source_media_library_id)]),
  ],
  bulk_job_changed: (e) => [
    on("getBulkJob", e.bulk_job_id),
    on("listBulkJobItems", e.bulk_job_id),
    on("getBulkJobItem", e.bulk_job_id),
    on("listMediaLibraryBulkJobs", e.media_library_id),
    // Jobs › Bulk jobs, its count and the status bar (#524).
    on("listBulkJobs"),
    // Its last verify, as that starts or is cancelled (#1215).
    ...mediaLibrary(e.media_library_id),
  ],
  // A Found album found, matched, chosen, confirmed or ignored: the review's
  // lists and counts, and the latest Scan's count still to match (#79).
  found_album_changed: (e) => [
    on("getFoundAlbum", e.found_album_id),
    on("listFoundAlbums", e.media_library_id),
    on("getScan"),
    on("listMediaLibraryScans", e.media_library_id),
  ],
  // What a scheduled Scan or verify found (#504): the library says so.
  scheduled_scan_found_albums: (e) => mediaLibrary(e.media_library_id),
  scheduled_verify_found_problems: (e) => mediaLibrary(e.media_library_id),
  // A Mirror stopped, or fell far behind (#1172).
  following_problem: (e) => mediaLibrary(e.media_library_id),
  // The dry run before a library follows another with a folder that has files
  // (#1176): as it is read, and each time it changes state.
  follow_dry_run_changed: (e) => [
    on("getFollowDryRun", e.media_library_id),
    on("listFollowDryRunFiles", e.media_library_id),
    on("listFollowDryRunHoldings", e.media_library_id),
    ...mediaLibrary(e.media_library_id),
  ],
  media_library_changed: (e) => mediaLibrary(e.media_library_id),
  // It may have gone with its Holdings (#1300), which Copies and Releases
  // name and count.
  media_library_deleted: (e) => [
    ...mediaLibrary(e.media_library_id),
    on("getHolding"),
    on("listCopies"),
    on("getCopy"),
    on("listReleaseCopies"),
    on("listReleases"),
  ],

  drive_changed: (e) => [
    on("getDrive", e.drive_id),
    on("listAgentDrives", e.agent_id),
  ],

  // About once a second per Drive while it rips, which a refetch keeps up
  // with.
  rip_session_changed: (e) => [
    on("listRipSessions"),
    on("getRipSession", e.session_id),
  ],

  // One per operation of a running job, tens a second: `live/jobs.ts`
  // patches the rows and the job in place, and refetches only the lists
  // the job may have joined or left.
  job_changed: (e, cache) => {
    jobChanged(cache, e);
    return [];
  },
};

/** What Mirrors still have of what their sources lost. */
const restorable: QueryKey[] = [on("listMediaLibraryRestorable"), on("listReleaseRestorable")];

/** A User, wherever their name or what they may do shows. */
function users(id: number): QueryKey[] {
  return [
    on("listUsers"),
    on("listAdmins"),
    on("listManagedUsers"),
    on("getManagedUser", id),
    // Their name shows as a member's, and it may be who is signed in.
    on("listUserGroups"),
    on("getUserGroup"),
    on("me"),
  ];
}

function artist(id: number): QueryKey[] {
  return [
    ...history("artist", id),
    on("listArtists"),
    // A pair drops out once either Artist changes, or goes.
    on("listSuggestedMerges"),
    on("artistSummary"),
    on("getArtist", id),
    // A new link or new Variants change what MusicBrainz offers it.
    on("getArtistVariantOffers", id),
    on("listReleases"),
    on("getRelease"),
    on("listCopies"),
    // Its names are in Holdings' paths, which may be out of date now.
    on("listReleaseHoldings"),
    on("previewMediaLibrary"),
  ];
}

/**
 * The edit history (#541): a change to an object makes a Change set, so its
 * own History and the feed (Recent Changes, and a set's Sheet) are stale.
 */
function history(object: HistoryObject, id: number): QueryKey[] {
  return [
    [{ _id: "getHistory", path: { object, id } }],
    on("listChangeSets"),
    on("getChangeSet"),
    on("listChangeSetTokens"),
  ];
}

function release(id: number): QueryKey[] {
  return [
    ...history("release", id),
    on("listReleases"),
    on("getRelease", id),
    on("listReleaseCopies", id),
    on("listSnapshots", id),
    on("pullDiff", id),
    on("listCopies"),
    // Its genre and year count in the summary.
    on("copySummary"),
    // Its MusicBrainz link counts in the Release list's.
    on("releaseSummary"),
    // Its credits count in the Artist list (#263).
    on("listArtists"),
    on("artistSummary"),
    // A Medium added or removed changes which Copies are ripped, which each
    // Collection counts (#454).
    on("listCollections"),
    // Its names are in its Holdings' paths, which may be out of date now.
    on("listReleaseHoldings", id),
    // A deleted one can't be restored, and one brought back can.
    ...restorable,
    on("previewMediaLibrary"),
  ];
}

function collection(id: number): QueryKey[] {
  return [
    ...history("collection", id),
    // Its folders from Locations (#88).
    on("getDiscogsFolderMappings", id),
    on("listCollections"),
    on("getCollection", id),
    on("getDiscogsLink", id),
    // Linking, refreshing and mapping condition options change these.
    on("listDiscogsFolders", id),
    on("listDiscogsFields", id),
    on("getDiscogsConditionMapping", id),
    on("listCopies"),
    on("copySummary"),
    on("listReleases"),
    on("releaseSummary"),
  ];
}

function suggestions(collectionId: number): QueryKey[] {
  return [
    on("getDiscogsImport", collectionId),
    on("listSuggestedCopies", collectionId),
  ];
}

function rip(e: {
  rip_id: number;
  copy_id: number;
  release_id: number;
}): QueryKey[] {
  return [
    on("listCopies"),
    on("getCopy", e.copy_id),
    on("listReleaseCopies", e.release_id),
    on("listCopyRips", e.copy_id),
    on("getRip", e.rip_id),
    // The ripped and Suspect counts beside Browse's title.
    on("copySummary"),
    // Each Release's best Verdict, and those without a Copy ripped (#263).
    on("listReleases"),
    on("releaseSummary"),
    // Each Artist's ripped Copies.
    on("listArtists"),
    // Each Collection's ripped count (#454).
    on("listCollections"),
    // A Drive's history of read rates: the event doesn't say its Drive.
    on("getDriveReadRates"),
  ];
}

function copy(e: {
  copy_id: number;
  collection_id: number;
  release_id: number;
}): QueryKey[] {
  return [
    ...history("copy", e.copy_id),
    on("listCopies"),
    on("getCopy", e.copy_id),
    // Its photos change it too (#85).
    on("listCopyPhotos", e.copy_id),
    // How many Copies the folder mappings would change (#88).
    on("getDiscogsFolderMappings", e.collection_id),
    on("listReleaseCopies", e.release_id),
    on("listCollections"),
    on("getCollection", e.collection_id),
    on("listLocations"),
    on("getLocation"),
    // The counts beside Browse's title.
    on("copySummary"),
    // Each Release's Copies, and the Release list's counts (#263).
    on("listReleases"),
    on("releaseSummary"),
    // Each Artist's Copies, and which Artists a Collection's Releases credit.
    on("listArtists"),
    on("artistSummary"),
  ];
}

function location(id: number): QueryKey[] {
  return [...history("location", id), on("listLocations"), on("getLocation", id), on("listCopies")];
}

function mediaLibrary(id: number): QueryKey[] {
  return [
    ...history("media_library", id),
    on("listMediaLibraries"),
    on("getMediaLibrary", id),
    on("previewMediaLibrary", id),
    // Its patterns name its Holdings' paths, which may be out of date now.
    on("listReleaseHoldings"),
    // A Mirror's say how each stands (#1200).
    on("listMediaLibraryHoldings", id),
    // What a paused one would remove, and what goes (#1201).
    on("listMediaLibraryRemovals", id),
    // What a Mirror lacks before it takes over, and what its old source alone
    // has after (#1203): that is of two libraries.
    on("listMediaLibraryLacking"),
    // What deleting it forgets, and what is in the way (#1300).
    on("getMediaLibraryDeletion", id),
    // What a verify found, or a trash emptied (#1202).
    ...restorable,
  ];
}

/** The invalidation for any event, including types this build doesn't know. */
export function invalidationFor(event: LiveEvent, cache: QueryClient): Invalidation {
  const entry = (
    invalidations as Record<string, (e: LiveEvent, cache: QueryClient) => Invalidation>
  )[event.type];
  // A newer server may send types this client doesn't know; ignore them.
  return entry ? entry(event, cache) : [];
}
