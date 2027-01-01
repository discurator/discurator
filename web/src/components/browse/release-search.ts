// Browse › Releases' state in the URL: the view, the filters, the sort and
// the page, as Copies keep theirs (`search.ts`). Every filter maps to one of
// `GET /api/releases`' parameters; the sidebar's scope goes on top.

import type {
  ListReleasesData,
  MediumFormat,
  Packaging,
  ReleasePart,
  ReleaseSort,
  ReleaseStatus,
  ReleaseType,
  SortOrder,
} from "@/client";
import { pageSizeOf } from "@/lib/list-views";
import { packagingNames, partNames, statusNames } from "@/lib/packaging";
import type { Scope } from "@/lib/scope";

import { type BrowseView, formatList, ids, list, releaseTypeList, year } from "./search";

export type ReleasesSearch = {
  view?: BrowseView;
  q?: string;
  /** Collections, in All Collections scope only. */
  collection?: number[];
  genre?: string[];
  year_min?: number;
  year_max?: number;
  holdings?: boolean;
  /** With a Medium of one of these Formats (#497). */
  format?: MediumFormat[];
  /** Of one of these types (#499). */
  release_type?: ReleaseType[];
  /** Linked to MusicBrainz, or not. */
  musicbrainz?: boolean;
  /** Linked to Discogs, or not. */
  discogs?: boolean;
  /** With a ripped Copy in the scope, or without one. */
  ripped?: boolean;
  /** In one of these Packagings, or `not_set` for none set (#878). */
  packaging?: (Packaging | "not_set")[];
  /** Of one of these release statuses, or `not_set` for none. */
  status?: (ReleaseStatus | "not_set")[];
  /** Coming with one of these, or `nothing`. */
  comes_with?: (ReleasePart | "nothing")[];
  sort?: ReleaseSort;
  order?: SortOrder;
  /** 1-based, in either view. */
  page?: number;
  /** Items per page, overriding the User's for a shared link. */
  size?: number;
};

const sorts: readonly ReleaseSort[] = [
  "relevance",
  "title",
  "artist",
  "date",
  "created_at",
  "country",
  "packaging",
  "status",
  "original_date",
  "copies",
  "rip_state",
];

/** Every Packaging, and `not_set`, in the facet's order. */
export const packagingChoices = [...(Object.keys(packagingNames) as Packaging[]), "not_set"] as const;
export const statusChoices = [...(Object.keys(statusNames) as ReleaseStatus[]), "not_set"] as const;
export const comesWithChoices = [...(Object.keys(partNames) as ReleasePart[]), "nothing"] as const;

/** `raw`'s values that are among `choices`, each once. */
function choicesOf<T extends string>(raw: unknown, choices: readonly T[]): T[] {
  return [...new Set(list(raw).filter((v): v is T => choices.includes(v as T)))];
}

function boolean(value: unknown): boolean | undefined {
  if (value === true || value === "true") return true;
  if (value === false || value === "false") return false;
  return undefined;
}

/** Read the URL's search, dropping anything that isn't one of ours. */
export function validateReleasesSearch(raw: Record<string, unknown>): ReleasesSearch {
  const page = Number(raw.page);
  const q = typeof raw.q === "string" || typeof raw.q === "number" ? String(raw.q).trim() : "";
  return compactReleases({
    view: raw.view === "table" || raw.view === "covers" ? raw.view : undefined,
    q: q ? q.slice(0, 200) : undefined,
    collection: ids(raw.collection),
    genre: list(raw.genre)
      .filter((v): v is string => typeof v === "string" && v.trim() !== "")
      .slice(0, 100),
    year_min: year(raw.year_min),
    year_max: year(raw.year_max),
    holdings: boolean(raw.holdings),
    format: formatList(raw.format),
    release_type: releaseTypeList(raw.release_type),
    musicbrainz: boolean(raw.musicbrainz),
    discogs: boolean(raw.discogs),
    ripped: boolean(raw.ripped),
    packaging: choicesOf(raw.packaging, packagingChoices),
    status: choicesOf(raw.status, statusChoices),
    comes_with: choicesOf(raw.comes_with, comesWithChoices),
    sort: sorts.includes(raw.sort as ReleaseSort) ? (raw.sort as ReleaseSort) : undefined,
    order: raw.order === "asc" || raw.order === "desc" ? raw.order : undefined,
    page: Number.isInteger(page) && page > 1 ? page : undefined,
    size: pageSizeOf(raw.size),
  });
}

/** Without the empty lists and `undefined`s, so URLs stay short. */
export function compactReleases(search: ReleasesSearch): ReleasesSearch {
  return Object.fromEntries(
    Object.entries(search).filter(([, v]) => v !== undefined && !(Array.isArray(v) && v.length === 0)),
  ) as ReleasesSearch;
}

/** The Collections the scope, or the Collection filter, asks for. */
export function releasesScope(search: ReleasesSearch, scope: Scope): { collection_id?: number[] } {
  if (scope !== "all") return { collection_id: [scope] };
  return search.collection?.length ? { collection_id: search.collection } : {};
}

/** `GET /api/releases`' query for `search`, in `scope`, for one page. */
export function releasesQuery(
  search: ReleasesSearch,
  scope: Scope,
  limit: number,
  offset: number,
): NonNullable<ListReleasesData["query"]> {
  return Object.fromEntries(
    Object.entries({
      limit,
      offset,
      ...releasesScope(search, scope),
      q: search.q,
      genre: search.genre?.length ? search.genre : undefined,
      year_min: search.year_min,
      year_max: search.year_max,
      has_holdings: search.holdings,
      format: search.format?.length ? search.format : undefined,
      release_type: search.release_type?.length ? search.release_type : undefined,
      has_musicbrainz: search.musicbrainz,
      has_discogs: search.discogs,
      has_ripped_copy: search.ripped,
      ...apart(search.packaging, "not_set", "packaging", "packaging_unset"),
      ...apart(search.status, "not_set", "status", "status_unset"),
      ...apart(search.comes_with, "nothing", "comes_with", "comes_with_nothing"),
      sort: search.sort,
      order: search.order,
    }).filter(([, v]) => v !== undefined),
  ) as NonNullable<ListReleasesData["query"]>;
}

/**
 * A facet's picks as the list's two parameters: the values, and `true` for
 * the choice of none (`not_set`, `nothing`) when it is picked.
 */
function apart<T extends string, N extends string, K extends string, U extends string>(
  picked: readonly (T | N)[] | undefined,
  none: N,
  key: K,
  unset: U,
): Partial<Record<K, T[]> & Record<U, true>> {
  const values = (picked ?? []).filter((v): v is T => v !== none);
  return {
    ...(values.length ? { [key]: values } : {}),
    ...((picked ?? []).includes(none) ? { [unset]: true } : {}),
  } as Partial<Record<K, T[]> & Record<U, true>>;
}
