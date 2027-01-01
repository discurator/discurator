// Browse's state in the URL: the view, the filters, the sort and the page,
// so a link shows the same Copies to whoever opens it. Every filter maps to
// one of `GET /api/copies`' parameters; the Collection scope (the sidebar's)
// is added on top.

import type { Condition, CopyKind, CopySort, ListCopiesData, MediumFormat, ReleaseType, SortOrder } from "@/client";
import { formats } from "@/lib/formats";
import { releaseTypes } from "@/lib/release-types";
import { pageSizeOf } from "@/lib/list-views";
import type { Scope } from "@/lib/scope";

import { copyKinds, holdingsParam, type RipState, ripStateParam, ripStates } from "./rips";

export type BrowseView = "table" | "covers";

export type SleeveOnly = "Generic" | "No Cover";

export type BrowseSearch = {
  view?: BrowseView;
  /** Search titles, Artists, Variants, Media and Tracks, and codes. */
  q?: string;
  /** Collections, in All Collections scope only. */
  collection?: number[];
  location?: number[];
  /** `false`: the Locations alone, without those under them. */
  sub?: false;
  /** Only Copies without a Location (`has_location=false`). */
  unplaced?: true;
  media_min?: Condition;
  media_max?: Condition;
  /** Only Copies whose media condition isn't graded (`media_graded=false`). */
  ungraded?: true;
  sleeve_min?: Condition;
  sleeve_max?: Condition;
  sleeve?: SleeveOnly[];
  genre?: string[];
  year_min?: number;
  year_max?: number;
  /** Rip state (#52): offered once the API has it (see `rips.ts`). */
  rip?: RipState[];
  /** Has Holdings (#56): offered once the API has it. */
  holdings?: boolean;
  /** The Release has a Medium of one of these Formats (#497). */
  format?: MediumFormat[];
  /** Physical or Digital Copies (#498). */
  kind?: CopyKind[];
  /** The Release is of one of these types (#499). */
  release_type?: ReleaseType[];
  sort?: CopySort;
  order?: SortOrder;
  /** 1-based, in either view. */
  page?: number;
  /** Items per page, overriding the User's for a shared link. */
  size?: number;
};

/** The Discogs grades, best first. */
export const conditions: readonly Condition[] = ["M", "NM", "VG+", "VG", "G+", "G", "F", "P"];

export const conditionNames: Record<Condition, string> = {
  M: "Mint",
  NM: "Near Mint",
  "VG+": "Very Good Plus",
  VG: "Very Good",
  "G+": "Good Plus",
  G: "Good",
  F: "Fair",
  P: "Poor",
};

const sorts: readonly CopySort[] = [
  "relevance",
  "title",
  "artist",
  "date",
  "created_at",
  "collection",
  "location",
  "media_condition",
  "sleeve_condition",
  "kind",
  "rip_state",
];

/**
 * Copies on a page until the User chooses, in Preferences or in the list's own
 * pager, how many: as many rows as in any list, but as many covers as fill
 * their rows. A choice counts for the covers too (#1156).
 */
export const defaultPageSize: Record<BrowseView, number | undefined> = { table: undefined, covers: 48 };

/** What a URL searches for, if anything: a number typed there is read as one. */
export function searchText(value: unknown): string | undefined {
  const q = typeof value === "string" || typeof value === "number" ? String(value).trim() : "";
  return q ? q.slice(0, 200) : undefined;
}

/** Read the URL's search, dropping anything that isn't one of ours. */
export function validateSearch(raw: Record<string, unknown>): BrowseSearch {
  const search: BrowseSearch = {};
  if (raw.view === "table" || raw.view === "covers") search.view = raw.view;
  search.q = searchText(raw.q);
  search.collection = ids(raw.collection);
  search.location = ids(raw.location);
  if (raw.sub === false) search.sub = false;
  if (raw.unplaced === true) search.unplaced = true;
  search.media_min = condition(raw.media_min);
  search.media_max = condition(raw.media_max);
  if (raw.ungraded === true) search.ungraded = true;
  search.sleeve_min = condition(raw.sleeve_min);
  search.sleeve_max = condition(raw.sleeve_max);
  search.sleeve = list(raw.sleeve).filter(
    (v): v is SleeveOnly => v === "Generic" || v === "No Cover",
  );
  search.genre = list(raw.genre)
    .filter((v): v is string => typeof v === "string" && v.trim() !== "")
    .slice(0, 100);
  search.year_min = year(raw.year_min);
  search.year_max = year(raw.year_max);
  search.rip = list(raw.rip).filter((v): v is RipState => ripStates.includes(v as RipState));
  if (typeof raw.holdings === "boolean") search.holdings = raw.holdings;
  search.format = formatList(raw.format);
  search.kind = copyKinds.filter((k) => list(raw.kind).includes(k));
  search.release_type = releaseTypeList(raw.release_type);
  if (sorts.includes(raw.sort as CopySort)) search.sort = raw.sort as CopySort;
  if (raw.order === "asc" || raw.order === "desc") search.order = raw.order;
  if (typeof raw.page === "number" && Number.isInteger(raw.page) && raw.page > 1) {
    search.page = raw.page;
  }
  search.size = pageSizeOf(raw.size);
  return compact(search);
}

/** Without the empty lists and `undefined`s, so URLs stay short. */
export function compact(search: BrowseSearch): BrowseSearch {
  const out: Record<string, unknown> = {};
  for (const [key, value] of Object.entries(search)) {
    if (value === undefined || (Array.isArray(value) && value.length === 0)) continue;
    out[key] = value;
  }
  return out as BrowseSearch;
}

/** The filters, without the view, the sort and the page. */
export type BrowseFilters = Omit<BrowseSearch, "view" | "sort" | "order" | "page" | "size">;

export function filtersOf(search: BrowseSearch): BrowseFilters {
  const { view: _view, sort: _sort, order: _order, page: _page, size: _size, ...filters } = search;
  return filters;
}

/** How many filters are set, the search left out; one per facet. */
export function filterCount(search: BrowseSearch, scope: Scope): number {
  const f = filtersOf(search);
  return [
    scope === "all" && !!f.collection?.length,
    !!f.location?.length || !!f.unplaced,
    !!(f.media_min || f.media_max || f.ungraded || f.sleeve_min || f.sleeve_max || f.sleeve?.length),
    !!f.genre?.length,
    f.year_min != null || f.year_max != null,
    !!f.rip?.length,
    f.holdings != null,
    !!f.format?.length,
    !!f.kind?.length,
    !!f.release_type?.length,
  ].filter(Boolean).length;
}

/** `GET /api/copies`' query for `search`, in `scope`, for one page. */
export function listQuery(
  search: BrowseSearch,
  scope: Scope,
  limit: number,
  offset: number,
): NonNullable<ListCopiesData["query"]> {
  const query: NonNullable<ListCopiesData["query"]> & Record<string, unknown> = {
    limit,
    offset,
    ...scopeQuery(search, scope),
  };
  if (search.q) query.q = search.q;
  if (search.location?.length) {
    query.location_id = search.location;
    if (search.sub === false) query.sub_locations = false;
  }
  if (search.unplaced) query.has_location = false;
  if (search.ungraded) {
    query.media_graded = false;
  } else {
    if (search.media_min) query.media_condition_min = search.media_min;
    if (search.media_max) query.media_condition_max = search.media_max;
  }
  if (search.sleeve_min) query.sleeve_condition_min = search.sleeve_min;
  if (search.sleeve_max) query.sleeve_condition_max = search.sleeve_max;
  if (search.sleeve?.length) query.sleeve_condition = search.sleeve;
  if (search.genre?.length) query.genre = search.genre;
  if (search.year_min != null) query.year_min = search.year_min;
  if (search.year_max != null) query.year_max = search.year_max;
  // Not parameters yet (#52, #56): sent once `rips.ts` names them.
  if (search.rip?.length && ripStateParam) query[ripStateParam] = search.rip;
  if (search.holdings != null && holdingsParam) query[holdingsParam] = search.holdings;
  if (search.format?.length) query.format = search.format;
  if (search.kind?.length) query.kind = search.kind;
  if (search.release_type?.length) query.release_type = search.release_type;
  if (search.sort) query.sort = search.sort;
  if (search.order) query.order = search.order;
  return query;
}

/** The Collections the scope, or the Collection filter, asks for. */
export function scopeQuery(search: BrowseSearch, scope: Scope): { collection_id?: number[] } {
  if (scope !== "all") return { collection_id: [scope] };
  return search.collection?.length ? { collection_id: search.collection } : {};
}

export function list(value: unknown): unknown[] {
  if (value === undefined || value === null) return [];
  return Array.isArray(value) ? value : [value];
}

/** The Formats a URL names, each once, in the order a form lists them. */
export function formatList(value: unknown): MediumFormat[] {
  const named = list(value);
  return formats.filter((f) => named.includes(f));
}

/** The Release types a URL names, each once, in the order a form lists them. */
export function releaseTypeList(value: unknown): ReleaseType[] {
  const named = list(value);
  return releaseTypes.filter((t) => named.includes(t));
}

export function ids(value: unknown): number[] {
  return list(value)
    .filter((v): v is number => typeof v === "number" && Number.isInteger(v) && v > 0)
    .slice(0, 100);
}

function condition(value: unknown): Condition | undefined {
  return conditions.includes(value as Condition) ? (value as Condition) : undefined;
}

export function year(value: unknown): number | undefined {
  return typeof value === "number" && Number.isInteger(value) && value >= 1000 && value <= 9999
    ? value
    : undefined;
}
