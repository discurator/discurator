// What the Add flow looks a barcode or a search up in: Discurator's own
// Releases and each source on its own (`GET /api/barcodes/{barcode}`,
// `…/musicbrainz`, `…/discogs`), so whichever answers first shows at once and
// a Retry asks only the source that didn't answer. A text search asks the
// Release list's search and each source's own instead.

import { type QueryClient, useQueries, useQuery, type UseQueryResult } from "@tanstack/react-query";

import type { Copy, DiscogsReleaseSummary, KnownRelease, MetadataSource, MusicBrainzReleaseSummary } from "@/client";
import {
  listReleaseCopiesOptions,
  listReleasesOptions,
  lookUpBarcodeOnDiscogsOptions,
  lookUpBarcodeOnMusicbrainzOptions,
  lookUpBarcodeOptions,
  searchDiscogsReleasesOptions,
  searchMusicbrainzReleasesOptions,
} from "@/client/@tanstack/react-query.gen";
import { errorCode, errorMessage } from "@/lib/format";
import { searchFor } from "@/lib/same-name";
import { on } from "@/live/invalidations";

/** How many candidates a text search asks each source for. */
const searchLimit = 25;

/** How many of the Releases here a text search shows: the best few. */
const knownLimit = 5;

/** One source's answer, as a column shows it. */
export type SourceAnswer<T> = {
  source: MetadataSource;
  candidates: T[];
  pending: boolean;
  /** Why it has no candidates, if it failed. */
  problem?: SourceProblem;
  /** Ask this source again, and only it. */
  retry: () => void;
  retrying: boolean;
};

export type SourceProblem = {
  /** `busy`, `timed_out` and `failed` can be retried; `unlinked` can't. */
  kind: "busy" | "timed_out" | "failed" | "unlinked";
  message: string;
};

export const sourceNames: Record<MetadataSource, string> = {
  musicbrainz: "MusicBrainz",
  discogs: "Discogs",
};

/** Why a source's lookup or search failed, by the server's error code. */
export function problemOf(error: unknown): SourceProblem {
  const message = errorMessage(error);
  switch (errorCode(error)) {
    case "busy":
      return { kind: "busy", message };
    case "timed_out":
      return { kind: "timed_out", message };
    case "conflict":
      return { kind: "unlinked", message };
    default:
      return { kind: "failed", message };
  }
}

function answer<T>(
  source: MetadataSource,
  query: UseQueryResult<unknown, unknown>,
  candidates: T[] | undefined,
  waiting = false,
): SourceAnswer<T> {
  return {
    source,
    candidates: candidates ?? [],
    pending: waiting || (query.isPending && query.fetchStatus !== "idle"),
    problem: query.isError ? problemOf(query.error) : undefined,
    retry: () => void query.refetch(),
    retrying: query.isFetching && query.isError,
  };
}

export type Lookup = {
  /** The Releases already in Discurator it may be, each once. */
  known: KnownRelease[];
  /** How many there are in all: a text search shows only the best few. */
  knownTotal: number;
  /** Still asking Discurator for its own Releases. */
  knownPending: boolean;
  /** Discurator couldn't say what it has, so it isn't known to have nothing. */
  knownProblem?: { message: string; retry: () => void };
  musicbrainz: SourceAnswer<MusicBrainzReleaseSummary>;
  discogs: SourceAnswer<DiscogsReleaseSummary>;
};

/**
 * Discurator's Releases and each source's candidates for `barcode` (none
 * while it's `null`), for a Copy going in the Collection `collectionId`.
 * Source errors aren't retried here: the server has already retried.
 *
 * While `collectionsLoading`, the Collection isn't known yet and nothing can
 * be asked, so a barcode that is already there (a phone's camera reads one
 * at once) counts as pending rather than as found nowhere (#276).
 */
export function useBarcodeLookup(
  barcode: string | null,
  collectionId: number | null,
  collectionsLoading: boolean,
): Lookup {
  const enabled = barcode != null && collectionId != null;
  const waiting = barcode != null && collectionId == null && collectionsLoading;
  const options = { path: { barcode: barcode ?? "" }, query: { collection_id: collectionId ?? 0 } };
  const own = useQuery({ ...lookUpBarcodeOptions(options), enabled, retry: false, staleTime: 60_000 });
  const musicbrainz = useQuery({ ...lookUpBarcodeOnMusicbrainzOptions(options), enabled, retry: false, staleTime: 60_000 });
  const discogs = useQuery({ ...lookUpBarcodeOnDiscogsOptions(options), enabled, retry: false, staleTime: 60_000 });
  const known = mergeKnown([musicbrainz.data?.releases, discogs.data?.releases, own.data?.releases]);
  return {
    known,
    knownTotal: known.length,
    knownPending: waiting || (enabled && own.isPending),
    knownProblem: knownProblem([own]),
    musicbrainz: answer("musicbrainz", musicbrainz, musicbrainz.data?.candidates, waiting),
    discogs: answer("discogs", discogs, discogs.data?.candidates, waiting),
  };
}

/** Why Discurator didn't say what it has, if one of `queries` failed. */
function knownProblem(queries: UseQueryResult<unknown, unknown>[]): Lookup["knownProblem"] {
  const failed = queries.filter((q) => q.isLoadingError);
  if (failed.length === 0) return undefined;
  return {
    message: errorMessage(failed[0].error),
    retry: () => failed.forEach((q) => void q.refetch()),
  };
}

/**
 * The best few Releases here matching `text`, with their Copies, and each
 * source's releases matching it (none while it's `null`). Discogs is asked
 * with the Collection's token when it has one.
 */
export function useTextSearch(text: string | null, collectionId: number | null): Lookup {
  const enabled = text != null && text.trim() !== "";
  const q = text?.trim() ?? "";
  const own = useQuery({
    ...listReleasesOptions({ query: { q: searchFor(q), limit: knownLimit } }),
    enabled,
    retry: false,
  });
  const releases = (enabled && own.data?.releases) || [];
  // The list only counts a Release's Copies, and which Collections they are
  // in decides whether it's there already.
  const copies = useQueries({
    queries: releases.map(({ id }) => ({ ...listReleaseCopiesOptions({ path: { id } }), retry: false })),
  });
  const musicbrainz = useQuery({
    ...searchMusicbrainzReleasesOptions({ query: { q, limit: searchLimit } }),
    enabled,
    retry: false,
    staleTime: 60_000,
  });
  const discogs = useQuery({
    ...searchDiscogsReleasesOptions({
      query: { q, limit: searchLimit, ...(collectionId != null ? { collection_id: collectionId } : {}) },
    }),
    enabled,
    retry: false,
    staleTime: 60_000,
  });
  // Shown together, once their Copies are here too: "No Copies yet" would be
  // wrong until then.
  const ready = copies.every((c) => c.data);
  return {
    known: ready ? releases.map((release, i) => ({ release, copies: copies[i].data ?? [], matched_by: [] })) : [],
    knownTotal: own.data?.total ?? 0,
    knownPending: enabled && (own.isPending || copies.some((c) => c.isPending)),
    knownProblem: knownProblem([own, ...copies]),
    musicbrainz: answer("musicbrainz", musicbrainz, linkedFirst(musicbrainz.data?.releases)),
    discogs: answer("discogs", discogs, linkedFirst(discogs.data?.releases)),
  };
}

function linkedFirst<T extends { release_id?: number | null }>(candidates: T[] | undefined): T[] | undefined {
  return candidates && [...candidates].sort((a, b) => Number(a.release_id == null) - Number(b.release_id == null));
}

/**
 * The lookups' Releases as one list, each once: MusicBrainz's, then
 * Discogs', then those with the barcode themselves, with every way it
 * matched.
 */
export function mergeKnown(lists: (KnownRelease[] | undefined)[]): KnownRelease[] {
  const merged = new Map<number, KnownRelease>();
  for (const list of lists) {
    for (const known of list ?? []) {
      const had = merged.get(known.release.id);
      if (had) {
        const matched_by = [...had.matched_by, ...known.matched_by.filter((m) => !had.matched_by.includes(m))];
        merged.set(known.release.id, { ...had, matched_by });
      } else {
        merged.set(known.release.id, known);
      }
    }
  }
  return [...merged.values()];
}

/** What says which Releases are here: they change when a Release or a Copy is added or undone. */
const lookups = [
  "lookUpBarcode",
  "lookUpBarcodeOnMusicbrainz",
  "lookUpBarcodeOnDiscogs",
  "listReleases",
  "listReleaseCopies",
] as const;

/** Ask the lookups and searches again: a Release or a Copy was added or undone. */
export function staleLookups(queryClient: QueryClient) {
  for (const id of lookups) {
    void queryClient.invalidateQueries({ queryKey: on(id) });
  }
}

/** Has the lookup finished, with nothing found anywhere? */
export function foundNothing(lookup: Lookup): boolean {
  const done = (a: SourceAnswer<unknown>) => !a.pending && a.candidates.length === 0;
  const noneHere = !lookup.knownPending && !lookup.knownProblem && lookup.known.length === 0;
  return noneHere && done(lookup.musicbrainz) && done(lookup.discogs);
}

/** How many Media a Discogs release has, from its formats ("2xCD"), at least 1. */
export function discogsMediaCount(release: DiscogsReleaseSummary): number {
  for (const format of release.formats) {
    const many = /^(\d+)\s*[x×]\s*/i.exec(format);
    if (many) return Math.max(1, Number(many[1]));
  }
  return 1;
}

/** Those of a Release's `copies` in the Collection `collectionId`. */
export function copiesIn(copies: Copy[] | undefined, collectionId: number | null): Copy[] {
  return copies?.filter((c) => c.collection_id === collectionId) ?? [];
}
