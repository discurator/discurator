// The words the edit history uses (ADR 0012, #541): how a Change set was
// made, what kind of object a Change is about, what each field is called,
// and how the counts of a large run read. No React here, so the tests and
// every screen read the same words.

import type { ChangeAction, ChangeCount, ChangeSet, ChangeVia, HistoryObject, SystemRun } from "@/client";
import { clock, daysSince, formatNumber, shortDay } from "@/lib/format";
import type { NameOf } from "@/lib/user-names";

/** How a Change set came, for the filter and the chip. */
export const viaNames: Record<ChangeVia, string> = {
  web: "Web app",
  token: "API token",
  mcp: "MCP",
  device: "Mac app",
  system: "System run",
};

/** The system runs, as the chip names them. */
export const runNames: Record<SystemRun, string> = {
  pull: "Pull",
  discogs_pull: "Discogs pull",
  discogs_push: "Discogs push",
  confirm: "Confirm Found albums",
  merge: "Merge",
  suggested_copies: "Suggested Copies",
  suggested_link: "Suggested link",
  fill_in: "Fill-in pull",
  rip: "Rip",
};

export const objects: readonly HistoryObject[] = ["release", "artist", "copy", "collection", "location", "media_library"];

/** One of a kind and many: "Release", "Releases". */
export const objectNames: Record<HistoryObject, [string, string]> = {
  release: ["Release", "Releases"],
  artist: ["Artist", "Artists"],
  copy: ["Copy", "Copies"],
  collection: ["Collection", "Collections"],
  location: ["Location", "Locations"],
  media_library: ["Media library", "Media libraries"],
};

export function objectName(object: HistoryObject, count = 1): string {
  return objectNames[object][count === 1 ? 0 : 1];
}

/** Whose change it is: the User, or Discurator for a run nobody started. */
export function author(set: Pick<ChangeSet, "user">, nameOf: NameOf): string {
  return set.user ? nameOf(set.user) : "Discurator";
}

/** The day, as a history's heading: "Today", "Yesterday", "19 Nov", "3 Mar 2025". */
export function dayOf(iso: string, now = new Date()): string {
  const days = daysSince(iso, now);
  if (days === 0) return "Today";
  if (days === 1) return "Yesterday";
  return shortDay(iso, { now });
}

/** "Today, 10:12", "Yesterday, 21:40", "19 Nov, 08:00", "3 Mar 2025, 08:00". */
export function when(iso: string, now = new Date()): string {
  return `${dayOf(iso, now)}, ${clock(iso)}`;
}

/** `when` inside a sentence: "today, 10:12", "19 Nov, 08:00". */
export function whenInline(iso: string, now = new Date()): string {
  const at = when(iso, now);
  return at.startsWith("Today") || at.startsWith("Yesterday") ? at.charAt(0).toLowerCase() + at.slice(1) : at;
}

const actionWords: Record<ChangeAction, string> = { created: "made", changed: "changed", deleted: "deleted" };

/**
 * A Change set's counts in a line: "312 Releases and 312 Copies made",
 * "4 Releases changed, 1 Artist deleted". Empty when it has none.
 */
export function countsLine(counts: readonly ChangeCount[]): string {
  const byAction = new Map<ChangeAction, string[]>();
  for (const action of ["created", "changed", "deleted"] as const) {
    const parts = counts
      .filter((c) => c.action === action)
      .sort((a, b) => objects.indexOf(a.object) - objects.indexOf(b.object))
      .map((c) => `${formatNumber(c.count)} ${objectName(c.object, c.count)}`);
    if (parts.length) byAction.set(action, parts);
  }
  return [...byAction]
    .map(([action, parts]) => `${andList(parts)} ${actionWords[action]}`)
    .join(", ");
}

/** "a", "a and b", "a, b and c". */
export function andList(parts: string[]): string {
  if (parts.length < 2) return parts.join("");
  return `${parts.slice(0, -1).join(", ")} and ${parts[parts.length - 1]}`;
}

/**
 * A Change set's title in a list: the object's name for one Change, the
 * run's work for a run ("Confirm Found albums: 312 Releases and 312 Copies
 * made"), or the objects it changed.
 */
export function setTitle(set: ChangeSet): string {
  const labels = [...new Set(set.changes.map((c) => c.label))];
  if (labels.length === 1 && set.change_count <= set.changes.length) return labels[0];
  if (set.run) return runNames[set.run];
  if (!labels.length) return `${formatNumber(set.change_count)} Changes`;
  const rest = set.change_count - 2;
  return labels.length >= 2 && rest > 0
    ? `${labels[0]}, ${labels[1]} and ${formatNumber(rest)} more`
    : andList(labels.slice(0, 2));
}

/** The fields an object's own Change lists, by name; anything else says its name as is. */
const fieldNames: Record<HistoryObject, Record<string, string>> = {
  release: {
    title: "Title",
    artist_credit: "Artist credit",
    date: "Date",
    labels: "Labels",
    label: "Label",
    catalogue_number: "Catalogue number",
    barcode: "Barcode",
    country: "Country",
    genres: "Genres",
    genre: "Genre",
    release_type: "Release type",
    packaging: "Packaging",
    comes_with: "Comes with",
    status: "Release status",
    original_date: "Original date",
    notes: "Notes",
    musicbrainz_id: "MusicBrainz",
    musicbrainz_release_group_id: "MusicBrainz release group",
    discogs_id: "Discogs",
  },
  artist: {
    name: "Name",
    sort_name: "Sort name",
    musicbrainz_id: "MusicBrainz",
    discogs_id: "Discogs",
    artist_type: "Type",
    area: "Area",
    country: "Country",
    begin_date: "Began",
    end_date: "Ended",
    disambiguation: "Disambiguation",
  },
  copy: {
    kind: "Kind",
    collection_id: "Collection",
    release_id: "Release",
    location_id: "Location",
    sleeve_condition: "Sleeve Condition",
    sleeve_type: "Sleeve type",
    notes: "Notes",
    discogs_folder_id: "Discogs folder",
    missing_parts: "Missing parts",
  },
  collection: {
    name: "Name",
    owner_id: "Owner",
    default_media_library_id: "Default Media library",
    household_access: "Everyone who signs in",
    discogs_account: "Discogs account",
    import_filter: "What it imports",
  },
  location: { name: "Name", parent_id: "In", notes: "Notes" },
  media_library: {
    name: "Name",
    agent_id: "Agent",
    root_path: "Root",
    folder_pattern: "Folder pattern",
    medium_pattern: "Medium pattern",
    track_pattern: "Track pattern",
    path_variants: "Variants in paths",
    tag_variants: "Variants in tags",
    embed_front_cover: "Embed the front cover",
    write_cover_sidecar: "Write the cover beside",
    trash_retention_days: "Trash kept for",
    excluded_paths: "Excluded paths",
    follows: "Mirror of",
    scan_schedule: "Scan schedule",
    verify_schedule: "Verify schedule",
  },
};

export function fieldName(object: HistoryObject, field: string): string {
  return fieldNames[object][field] ?? field.replaceAll("_", " ");
}

/** Where a part's Changes are, in a line about the whole Change: a Track's under "Tracklist". */
export const partSections: Record<string, string> = {
  medium: "Tracklist",
  track: "Tracklist",
  disc: "Discs",
  pressing: "Pressing details",
  photo: "Photos",
  grant: "Sharing",
  user_group_grant: "Sharing",
};

/** The parts' sub-fields: a Medium's, a Track's and a Disc's Pressing details'. */
export const partFieldNames: Record<string, string> = {
  position: "position",
  number: "number",
  title: "title",
  format: "format",
  disc_ids: "disc IDs",
  artist_credit: "credit",
  length_ms: "length",
  medium_id: "Medium",
  caption: "caption",
  isrcs: "ISRCs",
  musicbrainz_recording_id: "MusicBrainz recording",
  musicbrainz_track_id: "MusicBrainz track",
  matrix: "matrix / runout",
  mastering_sid: "Mastering SID",
  mould_sid: "Mould SID",
};

/** Fields shown in the mono face. */
export const machine = new Set([
  "folder_pattern",
  "medium_pattern",
  "track_pattern",
  "root_path",
  "excluded_paths",
  "barcode",
  "catalogue_number",
  "musicbrainz_id",
  "discogs_id",
  "discogs_account",
  "disc_ids",
  "isrcs",
  "musicbrainz_release_group_id",
  "musicbrainz_recording_id",
  "musicbrainz_track_id",
  "matrix",
  "mastering_sid",
  "mould_sid",
]);

/** "3:41" from milliseconds. */
export function trackLength(ms: number): string {
  const seconds = Math.round(ms / 1000);
  return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
}

/** A part's field split: `track:57` is `["track", 57]`; an object's own field has no part. */
export function partOf(field: string): [string, number] | undefined {
  const [part, id] = field.split(":");
  const n = Number(id);
  return id != null && Number.isInteger(n) ? [part, n] : undefined;
}

/** What a User group's access is called, by the name the Change kept, since the group may be gone. */
export const userGroupField = (name: string | undefined) => (name ? `User group ${name}` : "A User group");

/** What a Change set did to one object, after its author's name: "changed 2 fields", "made this Copy". */
export function did(set: Pick<ChangeSet, "changes">): string {
  const object = set.changes[0] ? objectName(set.changes[0].object) : "object";
  for (const action of ["created", "deleted"] as const) {
    if (set.changes.some((c) => c.action === action)) return `${actionWords[action]} this ${object}`;
  }
  const fields = set.changes.reduce((n, c) => n + c.fields.length, 0);
  return `changed ${fields === 1 ? "1 field" : `${fields} fields`}`;
}
