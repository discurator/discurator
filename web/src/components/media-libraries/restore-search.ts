// The Restore tab's address (#1202): which of what can be restored it lists,
// and how. Removed Holdings are first, and left out of it.

import type { RestorableKind, RestorableSort, SortOrder } from "@/client";

export type RestoreView = "removed" | "kept" | "damaged";

export type RestoreSearch = {
  view?: Exclude<RestoreView, "removed">;
  q?: string;
  sort?: RestorableSort;
  order?: SortOrder;
  page?: number;
};

/** What each view asks for. Those a paused Mirror asks about are still at their places, as kept ones are. */
export const viewKinds: Record<RestoreView, RestorableKind[]> = {
  removed: ["removed"],
  kept: ["kept", "waiting"],
  damaged: ["damaged"],
};

export function validateRestoreSearch(raw: Record<string, unknown>): RestoreSearch {
  const page = Number(raw.page);
  const sorted = raw.sort === "folder" || raw.sort === "since";
  return {
    view: raw.view === "kept" || raw.view === "damaged" ? raw.view : undefined,
    q: (typeof raw.q === "string" || typeof raw.q === "number") && String(raw.q).trim() ? String(raw.q) : undefined,
    sort: sorted ? (raw.sort as RestorableSort) : undefined,
    order: sorted ? (raw.order === "desc" ? "desc" : "asc") : undefined,
    page: Number.isInteger(page) && page > 1 ? page : undefined,
  };
}
