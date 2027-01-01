// A Media library's Holdings list (#502): its state in the URL, as Browse's
// lists keep theirs (`components/browse/search.ts`), and its mapping to
// `GET /api/media-libraries/{id}/holdings`' parameters, which the server
// filters, sorts and pages by.

import type { HoldingSort, ListMediaLibraryHoldingsData, SortOrder, Verdict } from "@/client";
import { ids, list } from "@/components/browse/search";
import { pageSizeOf } from "@/lib/list-views";

/** A track file's format as the list filters by it, `kept_as_is` for any other (#500). */
export type HoldingFormat = "flac" | "mp3" | "mp4" | "ogg_vorbis" | "opus" | "kept_as_is";

export const holdingFormats: readonly HoldingFormat[] = ["flac", "mp3", "mp4", "ogg_vorbis", "opus", "kept_as_is"];

export const holdingFormatNames: Record<HoldingFormat, string> = {
  flac: "FLAC",
  mp3: "MP3",
  mp4: "M4A",
  ogg_vorbis: "Ogg Vorbis",
  opus: "Opus",
  kept_as_is: "Kept as is",
};

/** A format's name, or what the server sent when it is new to this client. */
export function holdingFormatName(format: string): string {
  return holdingFormatNames[format as HoldingFormat] ?? format;
}

const verdicts: readonly Verdict[] = ["accurate", "secure", "suspect"];

/** How a Mirror's Holding stands (#1200): as its source's, not yet, or one an Administrator kept that its source lost. */
export type MirrorState = "in_step" | "behind" | "kept";

export const mirrorStates: readonly MirrorState[] = ["in_step", "behind", "kept"];

export const mirrorStateNames: Record<MirrorState, string> = { in_step: "In step", behind: "Behind", kept: "Kept" };

export type HoldingsSearch = {
  q?: string;
  tags_differ?: boolean;
  paths_out_of_date?: boolean;
  verdict?: Verdict[];
  /** No Verdict: some Medium has no Rip. */
  unripped?: boolean;
  not_verified?: boolean;
  format?: HoldingFormat[];
  lossless?: boolean;
  holding_only?: boolean;
  /** Some of its files the Agent can't write (#1095). */
  unwritable?: boolean;
  collection?: number[];
  /** Only in a Mirror. */
  mirror?: MirrorState;
  sort?: HoldingSort;
  order?: SortOrder;
  /** 1-based. */
  page?: number;
  /** Items per page, overriding the User's for a shared link. */
  size?: number;
  /** The Holding whose Sheet is open. */
  holding?: number;
};

const sorts: readonly HoldingSort[] = ["folder", "title", "album_artist", "year", "size", "created_at", "verdict", "file_state"];

function boolean(value: unknown): boolean | undefined {
  if (value === true || value === "true") return true;
  if (value === false || value === "false") return false;
  return undefined;
}

/** Read the URL's search, dropping anything that isn't one of ours. */
export function validateHoldingsSearch(raw: Record<string, unknown>): HoldingsSearch {
  const page = Number(raw.page);
  const holding = Number(raw.holding);
  const q = typeof raw.q === "string" || typeof raw.q === "number" ? String(raw.q).trim() : "";
  return compactHoldings({
    q: q ? q.slice(0, 200) : undefined,
    tags_differ: boolean(raw.tags_differ),
    paths_out_of_date: boolean(raw.paths_out_of_date),
    verdict: verdicts.filter((v) => list(raw.verdict).includes(v)),
    unripped: boolean(raw.unripped),
    not_verified: boolean(raw.not_verified),
    format: holdingFormats.filter((f) => list(raw.format).includes(f)),
    lossless: boolean(raw.lossless),
    holding_only: boolean(raw.holding_only),
    unwritable: boolean(raw.unwritable),
    collection: ids(raw.collection),
    mirror: mirrorStates.find((state) => state === raw.mirror),
    sort: sorts.includes(raw.sort as HoldingSort) ? (raw.sort as HoldingSort) : undefined,
    order: raw.order === "asc" || raw.order === "desc" ? raw.order : undefined,
    page: Number.isInteger(page) && page > 1 ? page : undefined,
    size: pageSizeOf(raw.size),
    holding: Number.isSafeInteger(holding) && holding > 0 ? holding : undefined,
  });
}

/** Without the empty lists and `undefined`s, so URLs stay short. */
export function compactHoldings(search: HoldingsSearch): HoldingsSearch {
  return Object.fromEntries(
    Object.entries(search).filter(([, v]) => v !== undefined && !(Array.isArray(v) && v.length === 0)),
  ) as HoldingsSearch;
}

export type HoldingsFilters = Omit<NonNullable<ListMediaLibraryHoldingsData["query"]>, "limit" | "offset">;

/**
 * The list's filters and sort as the API's parameters: the list's own, and
 * the same for "all that match" (`…/holdings/ids`). Every filter must hold,
 * as the server ANDs them; a filter of several values holds for any.
 */
export function holdingsFilters(search: HoldingsSearch): HoldingsFilters {
  return Object.fromEntries(
    Object.entries({
      q: search.q,
      tags_differ: search.tags_differ,
      paths_out_of_date: search.paths_out_of_date,
      verdict: search.verdict?.length ? search.verdict : undefined,
      unripped: search.unripped,
      not_verified: search.not_verified,
      format: search.format?.length ? search.format : undefined,
      lossless: search.lossless,
      holding_only: search.holding_only,
      unwritable: search.unwritable,
      collection_id: search.collection?.length ? search.collection : undefined,
      // One that is kept counts as in step.
      in_step: search.mirror && search.mirror !== "kept" ? search.mirror === "in_step" : undefined,
      kept: search.mirror === "kept" ? true : search.mirror === "in_step" ? false : undefined,
      sort: search.sort,
      order: search.order,
    }).filter(([, v]) => v !== undefined),
  ) as HoldingsFilters;
}

/** `GET …/holdings`' query for one page. */
export function holdingsQuery(
  search: HoldingsSearch,
  limit: number,
  offset: number,
): NonNullable<ListMediaLibraryHoldingsData["query"]> {
  return { ...holdingsFilters(search), limit, offset };
}

/** Whether any filter (or the search) narrows the list. */
export function isFiltered(search: HoldingsSearch): boolean {
  const { sort: _sort, order: _order, page: _page, size: _size, holding: _holding, ...filters } = search;
  return Object.keys(compactHoldings(filters)).length > 0;
}
