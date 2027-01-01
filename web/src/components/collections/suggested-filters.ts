// What of a Collection's Suggested Copies the tab lists, and in what order
// (#1235): the filters, the sorts and the columns. The list, the count
// beside its heading and "Accept N Copies" all take their filters from
// `narrowing`, so accepting takes what's listed and nothing else.

import type { ColumnChoice, ListFilter } from "kumimono";

import type {
  DiscogsImport,
  ListSuggestedCopiesData,
  MediumFormat,
  SuggestedCopyAccept,
  SuggestedCopyFolder,
  SuggestedCopyPage,
  SuggestedCopySort,
} from "@/client";
import { within } from "@/components/browse/filter-sections";
import { kitSorts } from "@/components/browse/list-parts";
import type { SortOptions } from "@/components/browse/sort";
import { formatNames, formats } from "@/lib/formats";

export type SuggestedKind = "all" | "matched_copy" | "matched" | "new_release" | "needs_review" | "dismissed";

export type SuggestedFilters = {
  kind: SuggestedKind;
  /** Words in the title, the artists or the catalogue numbers. */
  q: string;
  /** Any of these Discogs folders. Whole, so one whose last item was accepted keeps its name here. */
  folders: SuggestedCopyFolder[];
  /** Any of these Formats. */
  formats: MediumFormat[];
};

export const noSuggestedFilters: SuggestedFilters = { kind: "all", q: "", folders: [], formats: [] };

export function isNarrowed({ kind, q, folders, formats }: SuggestedFilters): boolean {
  return !!q || folders.length > 0 || formats.length > 0 || (kind !== "all" && kind !== "dismissed");
}

type Query = NonNullable<ListSuggestedCopiesData["query"]>;

/** The filters, for the list and for accepting alike. */
function narrowing({ kind, q, folders, formats }: SuggestedFilters) {
  return {
    status: kind === "matched_copy" || kind === "matched" || kind === "new_release" ? kind : undefined,
    q: q || undefined,
    folderIds: folders.length ? folders.map((folder) => folder.id) : undefined,
    formats: formats.length ? formats : undefined,
  };
}

/** The list's query, before its page and order. */
export function suggestedQuery(filters: SuggestedFilters): Query {
  const { status, q, folderIds, formats } = narrowing(filters);
  return {
    status,
    needs_review: filters.kind === "needs_review" ? true : undefined,
    dismissed: filters.kind === "dismissed" ? true : undefined,
    q,
    discogs_folder_id: folderIds,
    format: formats,
  };
}

/** Accept everything listed, but those that need a look unless they are what's listed. */
export function acceptListed(filters: SuggestedFilters): SuggestedCopyAccept {
  const { status, q, folderIds, formats } = narrowing(filters);
  return {
    suggestions: "all",
    status: status ?? null,
    needs_review: filters.kind === "needs_review",
    // Left out when not filtered by: an older server doesn't know them.
    ...(q && { q }),
    ...(folderIds && { discogs_folder_ids: folderIds }),
    ...(formats && { formats }),
  };
}

export const suggestedSorts: SortOptions<SuggestedCopySort> = {
  options: [
    { sort: "title", order: "asc", label: "Title, A–Z" },
    { sort: "title", order: "desc", label: "Title, Z–A" },
    { sort: "artist", order: "asc", label: "Artist, A–Z" },
    { sort: "artist", order: "desc", label: "Artist, Z–A" },
    { sort: "year", order: "desc", label: "Year, newest first" },
    { sort: "year", order: "asc", label: "Year, oldest first" },
    { sort: "date_added", order: "desc", label: "Added on Discogs, newest first" },
    { sort: "date_added", order: "asc", label: "Added on Discogs, oldest first" },
    { sort: "status", order: "asc", label: "Becomes, existing first" },
    { sort: "status", order: "desc", label: "Becomes, new first" },
    { sort: "media_condition", order: "desc", label: "Media, best first" },
    { sort: "media_condition", order: "asc", label: "Media, worst first" },
    // Not "best first": Generic and No Cover, which are no grades, come before the best.
    { sort: "sleeve_condition", order: "desc", label: "Sleeve, worst last" },
    { sort: "sleeve_condition", order: "asc", label: "Sleeve, worst first" },
    { sort: "discogs_folder", order: "asc", label: "Folder, A–Z" },
    { sort: "discogs_folder", order: "desc", label: "Folder, Z–A" },
    { sort: "location", order: "asc", label: "Location, A–Z" },
    { sort: "location", order: "desc", label: "Location, Z–A" },
  ],
  initial: { sort: "title", order: "asc" },
};

/** The same, as the Kit takes them, each on the header of the column that shows it. */
export const suggestedListSorts = kitSorts(
  suggestedSorts,
  {
    title: "item",
    artist: "item",
    year: "item",
    date_added: "item",
    status: "becomes",
    media_condition: "media",
    sleeve_condition: "sleeve",
    discogs_folder: "folder",
    location: "location",
  },
  false,
);

export const suggestedColumnChoices: ColumnChoice[] = [
  { id: "item", label: "Discogs item", alwaysShown: true },
  { id: "becomes", label: "Becomes" },
  { id: "media", label: "Media" },
  { id: "sleeve", label: "Sleeve" },
  { id: "folder", label: "Folder" },
  { id: "notes", label: "Notes" },
  { id: "location", label: "Location" },
];

/** The Filters button's sections: the kind of those to review, then what `page` has to choose from. */
export function suggestedFilterSections({
  filters,
  counts,
  page,
  update,
}: {
  filters: SuggestedFilters;
  counts: DiscogsImport["suggestions"];
  /** Nothing from a server that can't filter by them. */
  page: Pick<SuggestedCopyPage, "discogs_folders" | "formats"> | undefined;
  update: (patch: Partial<SuggestedFilters>) => void;
}): ListFilter[] {
  const { kind } = filters;
  const sections: ListFilter[] = [];
  if (kind !== "dismissed") {
    sections.push({
      id: "kind",
      type: "single",
      label: "Kind",
      value: kind === "all" ? undefined : kind,
      onValueChange: (next) => update({ kind: (next as SuggestedKind | undefined) ?? "all" }),
      options: [
        ...(counts.matched_copy > 0 || kind === "matched_copy"
          ? [{ value: "matched_copy", label: "Matches a Copy", count: counts.matched_copy }]
          : []),
        { value: "matched", label: "Matches a Release", count: counts.matched },
        { value: "new_release", label: "New Release from Discogs", count: counts.new_release },
        { value: "needs_review", label: "Needs a look", count: counts.needs_review },
      ],
    });
  }
  if (!page) return sections;
  // A picked one that has none left stays, or it couldn't be taken off again.
  const folders = [
    ...page.discogs_folders,
    ...filters.folders
      .filter((picked) => !page.discogs_folders.some((folder) => folder.id === picked.id))
      .map((picked) => ({ ...picked, count: 0 })),
  ];
  const formatCount = (format: MediumFormat) => page.formats.find((one) => one.format === format)?.count ?? 0;
  sections.push(
    {
      id: "folder",
      type: "multiple",
      label: "Discogs folder",
      value: filters.folders.map((folder) => String(folder.id)),
      onValueChange: (ids) => update({ folders: folders.filter((folder) => ids.includes(String(folder.id))) }),
      options: folders.map((folder) => ({
        value: String(folder.id),
        label: folder.name ?? `Folder ${folder.id}`,
        count: folder.count,
      })),
    },
    {
      id: "format",
      type: "multiple",
      label: "Format",
      value: filters.formats,
      onValueChange: (value) => update({ formats: within(formats, value) }),
      options: formats
        .filter((format) => formatCount(format) > 0 || filters.formats.includes(format))
        .map((format) => ({ value: format, label: formatNames[format], count: formatCount(format) })),
    },
  );
  return sections;
}
