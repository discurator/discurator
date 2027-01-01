// The filter sections the catalogue's lists share, as Kumimono `ListToolbar`
// filters: each goes straight to the URL through the list's own `update`.

import { FilterRange, type ListFilter, NumberField, type Option } from "kumimono";

import type { useCollections } from "@/lib/catalogue";
import { formatNames, formats } from "@/lib/formats";
import { releaseTypeNames, releaseTypes } from "@/lib/release-types";
import { nameKeywords, type NameOf } from "@/lib/user-names";

import { yearPicked } from "./picked";
import type { BrowseSearch } from "./search";

type Section<K extends keyof BrowseSearch> = {
  search: Pick<BrowseSearch, K>;
  update: (patch: Partial<Pick<BrowseSearch, K>>) => void;
};

/** What a summary says for the Genre and Year sections. */
type Summary = {
  genres: { genre: string; count: number }[];
  year_min?: number | null;
  year_max?: number | null;
};

/** The picked values, in `all`'s order. */
export function within<T extends string>(all: readonly T[], picked: string[]): T[] {
  return all.filter((value) => picked.includes(value));
}

/** One of two answers, or neither; picking the picked one again clears it. */
export function yesNoFilter(
  id: string,
  label: string,
  answers: { yes: string; no: string },
  value: boolean | undefined,
  onChange: (value: boolean | undefined) => void,
): ListFilter {
  return {
    id,
    type: "single",
    label,
    options: [
      { value: "true", label: answers.yes },
      { value: "false", label: answers.no },
    ],
    value: value == null ? undefined : String(value),
    onValueChange: (picked) => onChange(picked == null ? undefined : picked === "true"),
  };
}

export function collectionFilter({
  search,
  update,
  collections,
  counts,
  nameOf,
}: Section<"collection"> & {
  collections: ReturnType<typeof useCollections>;
  /** How many of the list's Copies each has, where the list isn't of all of them: those with none are left out. */
  counts?: Map<number, number>;
  nameOf: NameOf;
}): ListFilter {
  const offered = (collections.data ?? []).filter(
    ({ id }) => !counts || counts.get(id) || search.collection?.includes(id),
  );
  const options: Option[] = offered.map((collection) => ({
    value: String(collection.id),
    label: collection.name,
    detail: nameOf(collection.owner),
    keywords: nameKeywords(collection.owner),
    count: counts ? (counts.get(collection.id) ?? 0) : collection.copy_count,
  }));
  return {
    id: "collection",
    type: "multiple",
    label: "Collection",
    options,
    value: (search.collection ?? []).map(String),
    onValueChange: (value) => update({ collection: value.map(Number) }),
    empty: "No Collection has that name.",
  };
}

export function holdingsFilter({ search, update }: Section<"holdings">): ListFilter {
  return yesNoFilter("holdings", "Holdings", { yes: "Has Holdings", no: "No Holdings" }, search.holdings, (holdings) =>
    update({ holdings }),
  );
}

export function formatFilter({ search, update }: Section<"format">): ListFilter {
  return {
    id: "format",
    type: "multiple",
    label: "Format",
    options: formats.map((format) => ({ value: format, label: formatNames[format] })),
    value: search.format ?? [],
    onValueChange: (value) => update({ format: within(formats, value) }),
  };
}

export function releaseTypeFilter({ search, update }: Section<"release_type">): ListFilter {
  return {
    id: "release_type",
    type: "multiple",
    label: "Type",
    options: releaseTypes.map((type) => ({ value: type, label: releaseTypeNames[type] })),
    value: search.release_type ?? [],
    onValueChange: (value) => update({ release_type: within(releaseTypes, value) }),
  };
}

/** Genres match ignoring case; the URL keeps the spelling it has. */
export function genreFilter({ search, update, summary }: Section<"genre"> & { summary?: Summary }): ListFilter {
  const genres = summary?.genres ?? [];
  return {
    id: "genre",
    type: "multiple",
    label: "Genre",
    options: genres.map((genre) => ({ value: genre.genre.toLowerCase(), label: genre.genre, count: genre.count })),
    value: (search.genre ?? []).map((genre) => genre.toLowerCase()),
    onValueChange: (value) =>
      update({
        genre: value.map(
          (picked) =>
            (search.genre ?? []).find((genre) => genre.toLowerCase() === picked) ??
            genres.find((genre) => genre.genre.toLowerCase() === picked)?.genre ??
            picked,
        ),
      }),
    empty: "No Genre has that name.",
  };
}

export function yearFilter({
  search,
  update,
  summary,
}: Section<"year_min" | "year_max"> & { summary?: Summary }): ListFilter {
  return {
    id: "year",
    type: "custom",
    label: "Year",
    picked: yearPicked(search),
    onClear: () => update({ year_min: undefined, year_max: undefined }),
    note: "Releases without a date are left out.",
    children: (
      <FilterRange
        from={
          <NumberField
            label="From"
            placeholder={summary?.year_min?.toString()}
            min={1000}
            max={9999}
            value={search.year_min}
            onValueChange={(year) => update({ year_min: year })}
          />
        }
        to={
          <NumberField
            label="To"
            placeholder={summary?.year_max?.toString()}
            min={1000}
            max={9999}
            value={search.year_max}
            onValueChange={(year) => update({ year_max: year })}
          />
        }
      />
    ),
  };
}
