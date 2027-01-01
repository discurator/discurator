// What a filter section says it has picked, in words.

import type { Condition } from "@/client";

import type { BrowseSearch } from "./search";

export function conditionPicked(search: BrowseSearch): string[] {
  const out: string[] = [];
  if (search.ungraded) out.push("Media not graded");
  else if (search.media_min || search.media_max) {
    out.push(`Media ${range(search.media_min, search.media_max)}`);
  }
  if (search.sleeve_min || search.sleeve_max) {
    out.push(`Sleeve ${range(search.sleeve_min, search.sleeve_max)}`);
  }
  for (const s of search.sleeve ?? []) out.push(s);
  return out;
}

function range(min?: Condition, max?: Condition): string {
  if (min && max) return min === max ? min : `${min}–${max}`;
  if (min) return `${min} or better`;
  return `${max} or worse`;
}

export function yearPicked(search: Pick<BrowseSearch, "year_min" | "year_max">): string[] {
  const { year_min: min, year_max: max } = search;
  if (min == null && max == null) return [];
  if (min != null && max != null) return [min === max ? `${min}` : `${min}–${max}`];
  return [min != null ? `${min} or later` : `${max} or earlier`];
}
