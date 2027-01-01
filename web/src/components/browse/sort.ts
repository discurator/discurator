// The lists' sorts (Copies, Releases, Artists): every sort a list's server
// side has, for the Kit's sort menu and column headers. Each list names its
// sorts in a `SortOptions`.

import type { ArtistSort, CopySort, ReleaseSort, SortOrder } from "@/client";

export type SortChoice<S extends string = CopySort> = { sort: S; order: SortOrder };

export type SortOption<S extends string> = SortChoice<S> & { label: string };

/** A list's sorts, and what it sorts by when the URL says nothing. */
export type SortOptions<S extends string> = {
  options: SortOption<S>[];
  /** The best-match sort while searching, if the list has one. */
  relevance?: S;
  /** The sort without a search. */
  initial: SortChoice<S>;
};

const titleArtistYear: SortOption<ReleaseSort & CopySort>[] = [
  { sort: "title", order: "asc", label: "Title, A–Z" },
  { sort: "title", order: "desc", label: "Title, Z–A" },
  { sort: "artist", order: "asc", label: "Artist, A–Z" },
  { sort: "artist", order: "desc", label: "Artist, Z–A" },
  { sort: "date", order: "desc", label: "Year, newest first" },
  { sort: "date", order: "asc", label: "Year, oldest first" },
  { sort: "created_at", order: "desc", label: "Added, newest first" },
  { sort: "created_at", order: "asc", label: "Added, oldest first" },
];

const rip: SortOption<ReleaseSort & CopySort>[] = [
  { sort: "rip_state", order: "desc", label: "Rip, best first" },
  { sort: "rip_state", order: "asc", label: "Rip, worst first" },
];

export const copySorts: SortOptions<CopySort> = {
  options: [
    ...titleArtistYear,
    { sort: "collection", order: "asc", label: "Collection, A–Z" },
    { sort: "collection", order: "desc", label: "Collection, Z–A" },
    { sort: "location", order: "asc", label: "Location, A–Z" },
    { sort: "location", order: "desc", label: "Location, Z–A" },
    // Conditions, rip states and Verdicts are worst to best in the server's
    // ascending order (#1232).
    { sort: "media_condition", order: "desc", label: "Media Condition, best first" },
    { sort: "media_condition", order: "asc", label: "Media Condition, worst first" },
    { sort: "sleeve_condition", order: "desc", label: "Sleeve Condition, best first" },
    { sort: "sleeve_condition", order: "asc", label: "Sleeve Condition, worst first" },
    { sort: "kind", order: "asc", label: "Kind, Digital first" },
    { sort: "kind", order: "desc", label: "Kind, Physical first" },
    ...rip,
  ],
  relevance: "relevance",
  initial: { sort: "title", order: "asc" },
};

export const releaseSorts: SortOptions<ReleaseSort> = {
  options: [
    ...titleArtistYear,
    { sort: "country", order: "asc", label: "Country, A–Z" },
    { sort: "country", order: "desc", label: "Country, Z–A" },
    { sort: "original_date", order: "asc", label: "Original date, oldest first" },
    { sort: "original_date", order: "desc", label: "Original date, newest first" },
    { sort: "packaging", order: "asc", label: "Packaging, A–Z" },
    { sort: "packaging", order: "desc", label: "Packaging, Z–A" },
    { sort: "status", order: "asc", label: "Release status, A–Z" },
    { sort: "status", order: "desc", label: "Release status, Z–A" },
    { sort: "copies", order: "desc", label: "Copies, most first" },
    { sort: "copies", order: "asc", label: "Copies, fewest first" },
    ...rip,
  ],
  relevance: "relevance",
  initial: { sort: "title", order: "asc" },
};

export const artistSorts: SortOptions<ArtistSort> = {
  options: [
    { sort: "name", order: "asc", label: "Name, A–Z" },
    { sort: "name", order: "desc", label: "Name, Z–A" },
    { sort: "sort_name", order: "asc", label: "Sort name, A–Z" },
    { sort: "sort_name", order: "desc", label: "Sort name, Z–A" },
    { sort: "releases", order: "desc", label: "Releases, most first" },
    { sort: "releases", order: "asc", label: "Releases, fewest first" },
    { sort: "appears_on", order: "desc", label: "Appears on, most first" },
    { sort: "appears_on", order: "asc", label: "Appears on, fewest first" },
    { sort: "copies", order: "desc", label: "Copies, most first" },
    { sort: "copies", order: "asc", label: "Copies, fewest first" },
    // The share of their Copies, as the column shows it.
    { sort: "ripped", order: "desc", label: "Ripped, most first" },
    { sort: "ripped", order: "asc", label: "Ripped, least first" },
  ],
  relevance: "relevance",
  initial: { sort: "sort_name", order: "asc" },
};

const bestMatch = "Best match";

/** The sort in effect: best match while searching, else the list's initial one. */
export function effectiveSort<S extends string>(
  sorts: SortOptions<S>,
  sort: S | undefined,
  order: SortOrder | undefined,
  searching: boolean,
): SortChoice<S> {
  const relevance = sorts.relevance;
  if (sort === undefined || sort === relevance) {
    return searching && relevance ? { sort: relevance, order: "asc" } : sorts.initial;
  }
  return { sort, order: order ?? "asc" };
}

export function sortLabel<S extends string>(sorts: SortOptions<S>, choice: SortChoice<S>): string {
  if (choice.sort === sorts.relevance) return bestMatch;
  return (
    sorts.options.find((o) => o.sort === choice.sort && o.order === choice.order)?.label ??
    sorts.options.find((o) => o.sort === choice.sort)?.label ??
    choice.sort
  );
}
