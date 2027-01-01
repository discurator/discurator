// How Suggested links sort, and the columns the User may hide (#1236). The
// two views show other columns, so each has its own of both. What a row
// doesn't have (no candidates) comes last either way: the server sorts.

import type { ColumnChoice } from "kumimono";

import type { SuggestedLinkSort } from "@/client";
import type { SortOption, SortOptions } from "@/components/browse/sort";

/** The column each sort is on. When it was found has none, so it's on the name's, as Added is on a Copy's title. */
export const linkSortColumns: Record<SuggestedLinkSort, string> = {
  found_at: "item",
  name: "item",
  source: "source",
  strength: "strength",
  best_candidate: "best",
  candidates: "count",
  dismissed_at: "dismissed",
};

const both: SortOption<SuggestedLinkSort>[] = [
  { sort: "found_at", order: "desc", label: "Found, newest first" },
  { sort: "found_at", order: "asc", label: "Found, oldest first" },
  { sort: "name", order: "asc", label: "Name, A–Z" },
  { sort: "name", order: "desc", label: "Name, Z–A" },
  { sort: "source", order: "asc", label: "Looking in, Discogs first" },
  { sort: "source", order: "desc", label: "Looking in, MusicBrainz first" },
];
const toReview: SortOption<SuggestedLinkSort>[] = [
  { sort: "strength", order: "desc", label: "Strength, strongest first" },
  { sort: "strength", order: "asc", label: "Strength, weakest first" },
  { sort: "best_candidate", order: "asc", label: "Best candidate, A–Z" },
  { sort: "best_candidate", order: "desc", label: "Best candidate, Z–A" },
];
const dismissed: SortOption<SuggestedLinkSort>[] = [
  { sort: "dismissed_at", order: "desc", label: "Dismissed, newest first" },
  { sort: "dismissed_at", order: "asc", label: "Dismissed, oldest first" },
];
const candidates: SortOption<SuggestedLinkSort>[] = [
  { sort: "candidates", order: "desc", label: "Candidates, most first" },
  { sort: "candidates", order: "asc", label: "Candidates, fewest first" },
];

const initial = { sort: "found_at", order: "desc" } as const;
export const reviewSorts: SortOptions<SuggestedLinkSort> = { options: [...both, ...toReview, ...candidates], initial };
export const dismissedSorts: SortOptions<SuggestedLinkSort> = { options: [...both, ...dismissed, ...candidates], initial };

const item: ColumnChoice = { id: "item", label: "Release or Artist", alwaysShown: true };
const source: ColumnChoice = { id: "source", label: "Looking in" };
const count: ColumnChoice = { id: "count", label: "Candidates" };
export const reviewColumns: ColumnChoice[] = [
  item,
  source,
  { id: "strength", label: "Strength" },
  { id: "best", label: "Best candidate" },
  count,
];
export const dismissedColumns: ColumnChoice[] = [item, source, { id: "dismissed", label: "Dismissed" }, count];
