// A library's Scan tab (#79): its state in the URL. The view (To review,
// Confirmed, Ignored, Changes), the review's search, match filter, order
// and page, the Found album whose Sheet is open, and for Changes the Scan and kind.
// None of it is remembered: the review is a task, not a list to come back to
// as you left it.

import type { ChangeKind, FoundAlbumSort, ListFoundAlbumsData, SortOrder } from "@/client";
import { pageSizeOf } from "@/lib/list-views";

export type ScanView = "review" | "confirmed" | "ignored" | "changes";
/** How well an album matched: a suggestion's strength, or nothing. */
export type MatchFilter = "strong" | "good" | "weak" | "none";

export type ScanSearch = {
  view?: Exclude<ScanView, "review">;
  q?: string;
  match?: MatchFilter;
  sort?: FoundAlbumSort;
  order?: SortOrder;
  page?: number;
  size?: number;
  /** The Found album whose Sheet is open. */
  album?: number;
  /** Changes: the Scan, else the latest. */
  scan?: number;
  /** Changes: only this kind. */
  kind?: ChangeKind;
};

const views: readonly ScanView[] = ["confirmed", "ignored", "changes"];
const sorts: readonly FoundAlbumSort[] = ["folder", "log", "strength", "release", "copy"];
const matches: readonly MatchFilter[] = ["strong", "good", "weak", "none"];
export const changeKinds: readonly ChangeKind[] = ["forgotten", "missing", "changed", "moved", "found", "gone"];

function positive(value: unknown): number | undefined {
  const n = Number(value);
  return Number.isSafeInteger(n) && n > 0 ? n : undefined;
}

export function validateScanSearch(raw: Record<string, unknown>): ScanSearch {
  const q = typeof raw.q === "string" || typeof raw.q === "number" ? String(raw.q).trim() : "";
  const page = positive(raw.page);
  return compactScan({
    view: views.includes(raw.view as ScanView) ? (raw.view as ScanSearch["view"]) : undefined,
    q: q ? q.slice(0, 200) : undefined,
    match: matches.includes(raw.match as MatchFilter) ? (raw.match as MatchFilter) : undefined,
    sort: sorts.includes(raw.sort as FoundAlbumSort) ? (raw.sort as FoundAlbumSort) : undefined,
    order: raw.order === "asc" || raw.order === "desc" ? raw.order : undefined,
    page: page && page > 1 ? page : undefined,
    size: pageSizeOf(raw.size),
    album: positive(raw.album),
    scan: positive(raw.scan),
    kind: changeKinds.includes(raw.kind as ChangeKind) ? (raw.kind as ChangeKind) : undefined,
  });
}

export function compactScan(search: ScanSearch): ScanSearch {
  return Object.fromEntries(Object.entries(search).filter(([, v]) => v !== undefined)) as ScanSearch;
}

export const viewStates = { review: "pending", confirmed: "confirmed", ignored: "ignored" } as const;

/** `GET …/found-albums`' query for a view, one page. */
export function foundAlbumsQuery(
  search: ScanSearch,
  limit: number,
  offset: number,
): NonNullable<ListFoundAlbumsData["query"]> {
  const view = search.view ?? "review";
  const state = view === "changes" ? "pending" : viewStates[view];
  const match = view === "review" ? search.match : undefined;
  return Object.fromEntries(
    Object.entries({
      state,
      q: search.q,
      strength: match && match !== "none" ? match : undefined,
      suggested: match === "none" ? false : undefined,
      limit,
      offset,
    }).filter(([, v]) => v !== undefined),
  ) as NonNullable<ListFoundAlbumsData["query"]>;
}
