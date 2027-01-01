// What a Fill-in pull (#877) can fill, from where, and what each is called:
// the dialog's rows in the design's order (#872, "Fill-in pull · the
// dialog"), with the sources each field can come from and which start on.

import type { ArtistField, ArtistPick, FillInPull, PullPick, ReleaseField } from "@/client";

export type FillInList = "releases" | "artists";

export type FieldDef<K extends string, S extends string> = {
  key: K;
  name: string;
  sources: S[];
  /** The source it starts with. */
  source: S;
  /** Ticked when the dialog opens. */
  on: boolean;
  /** Shown under the field. */
  note?: string;
};

export const releaseFields: FieldDef<ReleaseField, PullPick>[] = [
  { key: "packaging", name: "Packaging", sources: ["musicbrainz", "discogs"], source: "discogs", on: true },
  { key: "comes_with", name: "Comes with", sources: ["musicbrainz", "discogs"], source: "discogs", on: true },
  { key: "status", name: "Release status", sources: ["musicbrainz", "discogs"], source: "musicbrainz", on: true },
  { key: "original_date", name: "Original date", sources: ["musicbrainz", "discogs"], source: "musicbrainz", on: true },
  { key: "labels", name: "Labels", sources: ["musicbrainz", "discogs", "combine"], source: "combine", on: true },
  { key: "genres", name: "Genres", sources: ["musicbrainz", "discogs", "combine"], source: "combine", on: true },
  { key: "isrcs", name: "ISRCs", sources: ["musicbrainz"], source: "musicbrainz", on: false },
  { key: "barcode", name: "Barcode", sources: ["musicbrainz", "discogs"], source: "musicbrainz", on: false },
  { key: "date", name: "Date", sources: ["musicbrainz", "discogs"], source: "musicbrainz", on: false },
  { key: "country", name: "Country", sources: ["musicbrainz", "discogs"], source: "musicbrainz", on: false },
  { key: "release_type", name: "Type", sources: ["musicbrainz", "discogs"], source: "musicbrainz", on: false },
];

export const artistFields: FieldDef<ArtistField, ArtistPick>[] = [
  { key: "artist_type", name: "Type", sources: ["musicbrainz"], source: "musicbrainz", on: true },
  { key: "area", name: "Area", sources: ["musicbrainz"], source: "musicbrainz", on: true },
  { key: "country", name: "Country", sources: ["musicbrainz"], source: "musicbrainz", on: true },
  { key: "begin_date", name: "Begin", sources: ["musicbrainz"], source: "musicbrainz", on: true },
  { key: "end_date", name: "End", sources: ["musicbrainz"], source: "musicbrainz", on: true },
  { key: "disambiguation", name: "Disambiguation", sources: ["musicbrainz"], source: "musicbrainz", on: false },
];

export const pickNames: Record<PullPick, string> = {
  musicbrainz: "MusicBrainz",
  discogs: "Discogs",
  combine: "Both: Combine",
};

/**
 * Why a field can't be filled from the Snapshots kept: ISRCs aren't in
 * them, and Discogs' Original date is its master's.
 */
export function needsFetch(field: string, source: string): string | undefined {
  if (field === "isrcs") return "Not in the Snapshots yet. Turn on Fetch the sources again first.";
  if (field === "original_date" && source === "discogs")
    return "Discogs’ needs its master, so it needs Fetch the sources again first.";
  return undefined;
}

/** Which list a run was started over: the one whose fields it fills. */
export function listOf(pull: FillInPull): FillInList {
  return Object.keys(pull.release_fields ?? {}).length > 0 ? "releases" : "artists";
}

export function fieldName(list: FillInList, field: string): string {
  const defs: FieldDef<string, string>[] = list === "releases" ? releaseFields : artistFields;
  return defs.find((d) => d.key === field)?.name ?? field;
}

/** "Packaging, Comes with and Labels". */
export function fieldList(list: FillInList, fields: string[]): string {
  const names = fields.map((f) => fieldName(list, f));
  return names.length > 1 ? `${names.slice(0, -1).join(", ")} and ${names[names.length - 1]}` : (names[0] ?? "");
}

/** The fields a run fills, in its order. */
export function fieldsOf(pull: FillInPull): string[] {
  return pull.field_results.map((r) => r.field);
}

export const objectWords: Record<FillInList, { one: string; many: string }> = {
  releases: { one: "Release", many: "Releases" },
  artists: { one: "Artist", many: "Artists" },
};
